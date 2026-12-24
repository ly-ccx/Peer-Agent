//! Pillar 2 (ADR 165 Wave 3A): ResourceEdit complete draft, lease, approval, submission,
//! history, and SQLite persistence RPC domain (22 channels + `resource_edit.changed`).

pub(crate) mod execution;
pub(crate) mod state;
pub(crate) mod storage;

use crate::{
    protocol::RpcError,
    server::{RpcPeer, ServerContext},
};
use execution::{
    FileMutationLocks, GrantDecision, PermissionChallenge, ResolvedSubmissionTarget,
    build_challenge, execute_conditional_file_replace,
};
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use state::{
    RESOURCE_FILE_REPLACE_PROVIDER, Recipient, ReduceEvent, ResourceEditOperation,
    ResourceEditSource, ResourceEditTarget, ResourceEditViewHandle, ResourceEditWriter,
    ResourceTextDraft, execution_receipt, is_digest, is_token, normalize_handle, normalize_source,
    normalize_target, normalize_writer, now_iso, sha256_prefixed, valid_resource_edit_text,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use storage::ResourceEditStorage;
use tokio::sync::oneshot;

const DEFAULT_PERMISSION_WAIT_SECS: i64 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SenderKey {
    client_id: u64,
    sender_id: String,
}

#[derive(Debug, Clone)]
struct CallerMeta {
    sender: SenderKey,
    role: String,      // "main" | "resource"
    window_id: String, // e.g. "main" or resource window id
    native_reference: Option<Value>,
    native_source_current: Option<bool>,
}

#[derive(Clone)]
struct ViewRecord {
    sender: SenderKey,
    role: String,
    source: Option<ResourceEditSource>,
    target: ResourceEditTarget,
    handle: ResourceEditViewHandle,
    writer: Option<ResourceEditWriter>,
    peer: RpcPeer,
}

struct OpenRequestRecord {
    key: String,
    handle: Option<ResourceEditViewHandle>,
    cancelled: bool,
    in_flight: bool,
    cancel_token: CancellationToken,
}

struct PendingChallengeEntry {
    sender: SenderKey,
    window_id: String,
    payload_hash: String,
    challenge: PermissionChallenge,
    tx: Option<oneshot::Sender<bool>>,
}

struct ActiveExecutionEntry {
    sender: SenderKey,
    cancel: CancellationToken,
}

struct ServiceInner {
    disposed: bool,
    generation: u64,
    views: HashMap<String, ViewRecord>,
    open_requests: HashMap<(SenderKey, String), OpenRequestRecord>,
    active_executions: HashMap<(String, String), ActiveExecutionEntry>,
    pending_challenges: HashMap<(String, String), PendingChallengeEntry>,
}

pub(crate) struct ResourceEditService {
    storage: Arc<ResourceEditStorage>,
    locks: Arc<FileMutationLocks>,
    inner: Mutex<ServiceInner>,
}

fn fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

fn read_failure_code(status: &str) -> &'static str {
    match status {
        "scope_denied" | "permission_denied" => "RESOURCE_EDIT_SCOPE_DENIED",
        "not_found" => "RESOURCE_EDIT_FILE_NOT_FOUND",
        "version_changed" => "RESOURCE_EDIT_VERSION_CHANGED",
        "source_changed" => "RESOURCE_EDIT_SOURCE_CHANGED",
        "too_large" => "RESOURCE_EDIT_TEXT_LIMIT",
        "binary" | "not_file" => "RESOURCE_EDIT_UNSUPPORTED_TEXT",
        _ => "RESOURCE_EDIT_SOURCE_UNAVAILABLE",
    }
}

fn valid_page(req: &Value) -> Option<(Option<String>, usize)> {
    let limit_val = req.get("limit");
    let limit = match limit_val {
        None => 32usize,
        Some(v) => {
            let n = v.as_u64()?;
            if n == 0 || n > 64 {
                return None;
            }
            n as usize
        }
    };
    let cursor = match req.get("cursor") {
        None => None,
        Some(v) if v.is_null() => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_token(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    Some((cursor, limit))
}

fn check_allowed_keys(val: &Value, allowed: &[&str]) -> bool {
    val.as_object()
        .is_some_and(|obj| obj.keys().all(|k| allowed.contains(&k.as_str())))
}

fn unwrap_caller_and_payload(ctx: &ServerContext, params: &Value) -> (CallerMeta, Value) {
    let client_id = ctx.client_id();
    let default_sender = format!("client-{client_id}");
    let default_window = format!("window-{client_id}");

    if let Some(obj) = params.as_object()
        && obj.contains_key("request")
        && obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "request"
                    | "senderId"
                    | "senderRole"
                    | "windowId"
                    | "nativeReference"
                    | "nativeSourceCurrent"
            )
        })
    {
        let sender_id = obj
            .get("senderId")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
            .unwrap_or(default_sender);
        let role = obj
            .get("senderRole")
            .and_then(Value::as_str)
            .unwrap_or("main")
            .to_owned();
        let window_id = obj
            .get("windowId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
            .map(str::to_owned)
            .unwrap_or(default_window);
        let native_reference = obj.get("nativeReference").filter(|v| !v.is_null()).cloned();
        let native_source_current = obj.get("nativeSourceCurrent").and_then(Value::as_bool);
        let payload = obj.get("request").cloned().unwrap_or(Value::Null);
        return (
            CallerMeta {
                sender: SenderKey {
                    client_id,
                    sender_id,
                },
                role,
                window_id,
                native_reference,
                native_source_current,
            },
            payload,
        );
    }

    (
        CallerMeta {
            sender: SenderKey {
                client_id,
                sender_id: default_sender,
            },
            role: "main".into(),
            window_id: default_window,
            native_reference: None,
            native_source_current: None,
        },
        params.clone(),
    )
}

fn current_owner_conversation(ctx: &ServerContext, workspace_id: &str) -> Option<String> {
    let profile = ctx.project_host.host().profiles().read(workspace_id)?;
    if !profile.is_active() {
        return None;
    }
    let cid = profile.agent_conversation_id?;
    if cid.is_empty() || !is_token(&cid) {
        return None;
    }
    Some(cid)
}

fn effective_reference_for_source(
    source: &ResourceEditSource,
    native_reference: Option<&Value>,
) -> Option<Value> {
    match source {
        ResourceEditSource::Document { reference, .. } => serde_json::to_value(reference).ok(),
        ResourceEditSource::Native { path, observed, .. } => {
            let mut r = native_reference?.clone();
            let obj = r.as_object_mut()?;
            if let Some(p) = path {
                obj.insert("path".into(), json!(p));
            }
            obj.insert("kind".into(), json!("file"));
            obj.remove("relativeTo");
            obj.insert(
                "expectedObservation".into(),
                json!({
                    "resourceId": observed.resource_id,
                    "contentVersion": observed.content_version,
                }),
            );
            Some(r)
        }
    }
}

fn capture_source(
    ctx: &ServerContext,
    caller: &CallerMeta,
    source: &ResourceEditSource,
) -> Result<(ResourceEditTarget, String), &'static str> {
    let expected_role = match source {
        ResourceEditSource::Native { .. } => "resource",
        ResourceEditSource::Document { .. } => "main",
    };
    if caller.role != expected_role {
        return Err("RESOURCE_EDIT_SOURCE_CHANGED");
    }
    if matches!(source, ResourceEditSource::Native { .. })
        && caller.native_source_current == Some(false)
    {
        return Err("RESOURCE_EDIT_SOURCE_CHANGED");
    }
    let Some(doc_ref) = effective_reference_for_source(source, caller.native_reference.as_ref())
    else {
        return Err("RESOURCE_EDIT_SOURCE_CHANGED");
    };
    let workspace_id = doc_ref
        .get("workspaceId")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_SOURCE_UNAVAILABLE")?;
    let Some(owner_cid) = current_owner_conversation(ctx, workspace_id) else {
        return Err("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
    };

    let read = crate::fs_rpc::handle_file_read(ctx, &json!({ "documentReference": doc_ref }));
    if read.get("ok").and_then(Value::as_bool) != Some(true) {
        let st = read
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("source_unavailable");
        return Err(read_failure_code(st));
    }

    let resolved_path = read
        .get("resolvedPath")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_SOURCE_UNAVAILABLE")?;
    let content = read
        .get("content")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_UNSUPPORTED_TEXT")?;
    let obs = read
        .get("observation")
        .ok_or("RESOURCE_EDIT_VERSION_CHANGED")?;
    let obs_res_id = obs
        .get("resourceId")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_VERSION_CHANGED")?;
    let obs_ver = obs
        .get("contentVersion")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_VERSION_CHANGED")?;

    let expected_obs = source.observed();
    if obs_res_id != expected_obs.resource_id || obs_ver != expected_obs.content_version {
        return Err("RESOURCE_EDIT_VERSION_CHANGED");
    }
    if !valid_resource_edit_text(content) || sha256_prefixed(content.as_bytes()) != obs_ver {
        return Err("RESOURCE_EDIT_UNSUPPORTED_TEXT");
    }

    // Re-check owner conversation after read.
    if current_owner_conversation(ctx, workspace_id).as_deref() != Some(owner_cid.as_str()) {
        return Err("RESOURCE_EDIT_RECIPIENT_CHANGED");
    }

    let mut target_ref = doc_ref.clone();
    if let Some(obj) = target_ref.as_object_mut() {
        obj.insert("path".into(), json!(resolved_path));
        obj.insert("kind".into(), json!("file"));
        obj.remove("relativeTo");
        obj.insert(
            "expectedObservation".into(),
            json!({
                "resourceId": obs_res_id,
                "contentVersion": obs_ver,
            }),
        );
    }
    let raw_target = json!({
        "recipient": {
            "workspaceId": workspace_id,
            "conversationId": owner_cid,
        },
        "reference": target_ref,
        "base": {
            "resourceId": obs_res_id,
            "contentVersion": obs_ver,
        },
    });
    let target = normalize_target(&raw_target).ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
    Ok((target, content.to_owned()))
}

fn resolve_submission_target(
    ctx: &ServerContext,
    target: &ResourceEditTarget,
    include_content_version: bool,
) -> Result<ResolvedSubmissionTarget, &'static str> {
    let owner_cid = current_owner_conversation(ctx, &target.recipient.workspace_id)
        .ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
    if owner_cid != target.recipient.conversation_id {
        return Err("RESOURCE_EDIT_SOURCE_CHANGED");
    }
    let mut doc_ref =
        serde_json::to_value(&target.reference).map_err(|_| "RESOURCE_EDIT_SOURCE_CHANGED")?;
    if let Some(obj) = doc_ref.as_object_mut() {
        obj.insert(
            "expectedObservation".into(),
            json!({ "resourceId": target.base.resource_id }),
        );
        if !include_content_version {
            obj.insert("metadataOnly".into(), json!(true));
        }
    }
    let res = crate::fs_rpc::handle_file_read(ctx, &json!({ "documentReference": doc_ref }));
    if res.get("ok").and_then(Value::as_bool) != Some(true) {
        let st = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("source_unavailable");
        return Err(read_failure_code(st));
    }
    let resolved_path = res
        .get("resolvedPath")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
    let resolved_from = res
        .get("resolvedFrom")
        .and_then(Value::as_str)
        .ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
    let res_id = if include_content_version {
        res.get("observation")
            .and_then(|o| o.get("resourceId"))
            .and_then(Value::as_str)
    } else {
        res.get("identity")
            .and_then(|o| o.get("resourceId"))
            .and_then(Value::as_str)
    }
    .ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
    if resolved_path != target.reference.path || res_id != target.base.resource_id {
        return Err("RESOURCE_EDIT_SOURCE_CHANGED");
    }
    let content_version = res
        .get("observation")
        .and_then(|o| o.get("contentVersion"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(ResolvedSubmissionTarget {
        root: PathBuf::from(resolved_from),
        path: PathBuf::from(resolved_path),
        resource_id: res_id.to_owned(),
        content_version,
    })
}

fn can_read_retained(
    ctx: &ServerContext,
    caller: &CallerMeta,
    target: &ResourceEditTarget,
    bound_view: Option<&ViewRecord>,
) -> bool {
    if current_owner_conversation(ctx, &target.recipient.workspace_id).as_deref()
        != Some(target.recipient.conversation_id.as_str())
    {
        return false;
    }
    if caller.role != "main" {
        let Some(v) = bound_view else {
            return false;
        };
        if !matches!(v.source, Some(ResourceEditSource::Native { .. })) {
            return false;
        }
        if v.target.base.resource_id != target.base.resource_id {
            return false;
        }
    }
    let Ok(mut doc_ref) = serde_json::to_value(&target.reference) else {
        return false;
    };
    if let Some(obj) = doc_ref.as_object_mut() {
        obj.insert("metadataOnly".into(), json!(true));
        obj.remove("expectedObservation");
    }
    let meta = crate::fs_rpc::handle_file_read(ctx, &json!({ "documentReference": doc_ref }));
    meta.get("ok").and_then(Value::as_bool) == Some(true)
        && meta.get("metadataOnly").and_then(Value::as_bool) == Some(true)
        && meta
            .get("identity")
            .and_then(|i| i.get("resourceId"))
            .and_then(Value::as_str)
            == Some(target.base.resource_id.as_str())
}

impl ResourceEditService {
    pub(crate) fn new(data_home: PathBuf) -> Self {
        Self {
            storage: Arc::new(ResourceEditStorage::new(data_home)),
            locks: Arc::new(FileMutationLocks::default()),
            inner: Mutex::new(ServiceInner {
                disposed: false,
                generation: 0,
                views: HashMap::new(),
                open_requests: HashMap::new(),
                active_executions: HashMap::new(),
                pending_challenges: HashMap::new(),
            }),
        }
    }

    pub(crate) fn handles(method: &str) -> bool {
        matches!(
            method,
            peer_contract::registry::RESOURCE_EDIT_OPEN
                | "resource_edit.resume"
                | "resource_edit.cancel_open"
                | "resource_edit.read"
                | peer_contract::registry::RESOURCE_EDIT_ACQUIRE
                | peer_contract::registry::RESOURCE_EDIT_SAVE
                | peer_contract::registry::RESOURCE_EDIT_DISCARD
                | peer_contract::registry::RESOURCE_EDIT_CLOSE
                | peer_contract::registry::RESOURCE_EDIT_LIST
                | "resource_edit.history"
                | "resource_edit.snapshot"
                | "resource_edit.cleanup"
                | "resource_edit.archive"
                | "resource_edit.clear_delivery"
                | peer_contract::registry::RESOURCE_EDIT_SUBMIT
                | "resource_edit.continue_submission"
                | "resource_edit.operation_status"
                | "resource_edit.reconcile_submission"
                | "resource_edit.cancel_submission"
                | "resource_edit.decide_submission_permission"
                | "resource_edit.execution"
                | "resource_edit.submission"
                | "resource_edit.release_sender"
        )
    }

    fn emit_changed(&self, workspace_id: &str, notice: peer_contract::events::EditChanged) {
        let recipients: Vec<(RpcPeer, Vec<String>)> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut by_client: HashMap<u64, (RpcPeer, HashSet<String>)> = HashMap::new();
            for v in guard.views.values() {
                if v.target.recipient.workspace_id == workspace_id {
                    let entry = by_client
                        .entry(v.sender.client_id)
                        .or_insert_with(|| (v.peer.clone(), HashSet::new()));
                    entry.1.insert(v.sender.sender_id.clone());
                }
            }
            by_client
                .into_values()
                .map(|(peer, senders)| (peer, senders.into_iter().collect()))
                .collect()
        };
        if recipients.is_empty() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        for (peer, sender_ids) in recipients {
            let mut payload = notice.clone();
            payload.workspace_id = workspace_id.to_owned();
            payload.sender_ids = sender_ids
                .into_iter()
                .map(peer_contract::events::Sender::Name)
                .collect();
            rt.spawn(async move {
                let _ = peer
                    .emit::<peer_contract::registry::ResourceEditChanged>(payload)
                    .await;
            });
        }
    }

    fn retire_view_locked(
        &self,
        inner: &mut ServiceInner,
        view_id: &str,
    ) -> Option<(String, String, bool)> {
        let rec = inner.views.remove(view_id)?;
        let had_writer = rec.writer.is_some();
        let ws = rec.target.recipient.workspace_id.clone();
        let draft_id = rec.handle.draft_id.clone();
        self.storage.release_view(&ws, &rec.handle);
        Some((ws, draft_id, had_writer))
    }

    pub(crate) fn remove_client(&self, client_id: u64) {
        let mut notices = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let view_ids: Vec<String> = inner
                .views
                .iter()
                .filter(|(_, v)| v.sender.client_id == client_id)
                .map(|(k, _)| k.clone())
                .collect();
            for vid in view_ids {
                if let Some((ws, did, true)) = self.retire_view_locked(&mut inner, &vid) {
                    notices.push((
                        ws,
                        peer_contract::events::EditChanged {
                            kind: Some("writer".into()),
                            draft_id: Some(did.clone()),
                            ..Default::default()
                        },
                    ));
                }
            }
            inner.open_requests.retain(|(s, _), req| {
                if s.client_id == client_id {
                    req.cancel_token.cancel();
                    false
                } else {
                    true
                }
            });
            for entry in inner.active_executions.values() {
                if entry.sender.client_id == client_id {
                    entry.cancel.cancel();
                }
            }
            inner.pending_challenges.retain(|_, ch| {
                if ch.sender.client_id == client_id {
                    if let Some(tx) = ch.tx.take() {
                        let _ = tx.send(false);
                    }
                    false
                } else {
                    true
                }
            });
        }
        for (ws, notice) in notices {
            self.emit_changed(&ws, notice);
        }
    }

    pub(crate) fn remove_sender(&self, client_id: u64, sender_id: &str) {
        let target_sender = SenderKey {
            client_id,
            sender_id: sender_id.to_owned(),
        };
        let mut notices = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let view_ids: Vec<String> = inner
                .views
                .iter()
                .filter(|(_, v)| v.sender == target_sender)
                .map(|(k, _)| k.clone())
                .collect();
            for vid in view_ids {
                if let Some((ws, did, true)) = self.retire_view_locked(&mut inner, &vid) {
                    notices.push((
                        ws,
                        peer_contract::events::EditChanged {
                            kind: Some("writer".into()),
                            draft_id: Some(did.clone()),
                            ..Default::default()
                        },
                    ));
                }
            }
            inner.open_requests.retain(|(s, _), req| {
                if *s == target_sender {
                    req.cancel_token.cancel();
                    false
                } else {
                    true
                }
            });
            for entry in inner.active_executions.values() {
                if entry.sender == target_sender {
                    entry.cancel.cancel();
                }
            }
            inner.pending_challenges.retain(|_, ch| {
                if ch.sender == target_sender {
                    if let Some(tx) = ch.tx.take() {
                        let _ = tx.send(false);
                    }
                    false
                } else {
                    true
                }
            });
        }
        for (ws, notice) in notices {
            self.emit_changed(&ws, notice);
        }
    }

    pub(crate) fn shutdown(&self) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.disposed = true;
            for req in inner.open_requests.values() {
                req.cancel_token.cancel();
            }
            inner.open_requests.clear();
            for entry in inner.active_executions.values() {
                entry.cancel.cancel();
            }
            inner.active_executions.clear();
            for (_, mut ch) in inner.pending_challenges.drain() {
                if let Some(tx) = ch.tx.take() {
                    let _ = tx.send(false);
                }
            }
            inner.views.clear();
        }
        self.storage.shutdown();
    }

    fn locate_view(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        raw_handle: &Value,
    ) -> Result<ViewRecord, &'static str> {
        let Some(handle) = normalize_handle(raw_handle) else {
            return Err("RESOURCE_EDIT_VIEW_EXPIRED");
        };
        let rec = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed {
                return Err("RESOURCE_EDIT_VIEW_EXPIRED");
            }
            inner.views.get(&handle.view_id).cloned()
        };
        let Some(rec) = rec else {
            return Err("RESOURCE_EDIT_VIEW_EXPIRED");
        };
        if rec.sender != caller.sender
            || rec.role != caller.role
            || rec.handle != handle
            || (matches!(rec.source, Some(ResourceEditSource::Native { .. }))
                && caller.native_source_current == Some(false))
        {
            return Err("RESOURCE_EDIT_VIEW_EXPIRED");
        }
        if current_owner_conversation(ctx, &rec.target.recipient.workspace_id).as_deref()
            != Some(rec.target.recipient.conversation_id.as_str())
        {
            return Err("RESOURCE_EDIT_VIEW_EXPIRED");
        }
        Ok(rec)
    }

    fn attach_view(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        draft: &ResourceTextDraft,
        source: Option<ResourceEditSource>,
    ) -> Result<ResourceEditViewHandle, &'static str> {
        if !is_token(&caller.window_id) {
            return Err("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disposed {
            return Err("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
        }
        let sender_views = inner
            .views
            .values()
            .filter(|v| v.sender == caller.sender)
            .count();
        if inner.views.len() >= 64 || sender_views >= 32 {
            return Err("RESOURCE_EDIT_VIEW_LIMIT");
        }
        inner.generation = inner
            .generation
            .checked_add(1)
            .ok_or("RESOURCE_EDIT_VIEW_LIMIT")?;
        let handle = ResourceEditViewHandle {
            view_id: uuid::Uuid::new_v4().to_string(),
            window_id: caller.window_id.clone(),
            generation: inner.generation,
            draft_id: draft.id.clone(),
        };
        inner.views.insert(
            handle.view_id.clone(),
            ViewRecord {
                sender: caller.sender.clone(),
                role: caller.role.clone(),
                source,
                target: draft.target.clone(),
                handle: handle.clone(),
                writer: None,
                peer: ctx.peer.clone(),
            },
        );
        Ok(handle)
    }

    fn read_view_record(&self, rec: &ViewRecord) -> Value {
        match self
            .storage
            .read_draft(&rec.target.recipient.workspace_id, &rec.handle.draft_id)
        {
            Ok((draft, _)) => {
                if draft.target == rec.target {
                    json!({ "ok": true, "handle": rec.handle, "draft": draft })
                } else {
                    fail("RESOURCE_EDIT_SOURCE_CHANGED")
                }
            }
            Err(code) => fail(code),
        }
    }

    fn resolve_scope(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        req: &Value,
    ) -> Result<(String, Recipient, Option<ViewRecord>), &'static str> {
        let ws = req
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
            .ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
        let has_handle = req.get("handle").is_some_and(|v| !v.is_null());
        let record = if has_handle {
            Some(self.locate_view(ctx, caller, req.get("handle").unwrap())?)
        } else {
            None
        };
        if caller.role != "main" && !(caller.role == "resource" && record.is_some()) {
            return Err("RESOURCE_EDIT_SOURCE_CHANGED");
        }
        if let Some(ref rec) = record
            && rec.target.recipient.workspace_id != ws
        {
            return Err("RESOURCE_EDIT_SOURCE_CHANGED");
        }
        let owner_cid =
            current_owner_conversation(ctx, ws).ok_or("RESOURCE_EDIT_SOURCE_CHANGED")?;
        Ok((
            ws.to_owned(),
            Recipient {
                workspace_id: ws.to_owned(),
                conversation_id: owner_cid,
            },
            record,
        ))
    }

    fn belongs_to_scope(
        target: &ResourceEditTarget,
        recipient: &Recipient,
        bound_view: Option<&ViewRecord>,
    ) -> bool {
        target.recipient == *recipient
            && bound_view.is_none_or(|v| target.base.resource_id == v.target.base.resource_id)
    }

    fn bound_operation(
        &self,
        rec: &ViewRecord,
        request_id: &str,
    ) -> Result<ResourceEditOperation, &'static str> {
        let inspected = self.storage.inspect(&rec.target.recipient.workspace_id)?;
        let Some(op) = inspected
            .manifest
            .all_operations()
            .find(|o| o.request_id == request_id)
            .cloned()
        else {
            return Err("RESOURCE_EDIT_OPERATION_MISSING");
        };
        if op.draft_id == rec.handle.draft_id && op.target == rec.target {
            Ok(op)
        } else {
            Err("RESOURCE_EDIT_SCOPE_DENIED")
        }
    }

    fn query_operation_status(&self, rec: &ViewRecord, op: &ResourceEditOperation) -> Value {
        let ws = &op.target.recipient.workspace_id;
        let inspected = match self.storage.inspect(ws) {
            Ok(i) => i,
            Err(code) => return fail(code),
        };
        let Some(latest_op) = inspected
            .manifest
            .all_operations()
            .find(|o| o.request_id == op.request_id)
            .cloned()
        else {
            return fail("RESOURCE_EDIT_OPERATION_MISSING");
        };
        let exec_res = self.storage.execution_result(ws, &op.request_id);
        let (has_actual_result, governance) = match exec_res {
            Ok(found) => (
                true,
                found
                    .postlude
                    .map(|p| p.status)
                    .unwrap_or_else(|| "pending".into()),
            ),
            Err("RESOURCE_EDIT_EXECUTION_MISSING") => (false, "unavailable".into()),
            Err(code) => return fail(code),
        };

        let key = (ws.clone(), op.request_id.clone());
        let (live, permission, permission_elsewhere) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let live = inner.active_executions.contains_key(&key);
            let mut perm: Option<PermissionChallenge> = None;
            let mut elsewhere = false;
            if let Some(ch) = inner.pending_challenges.get(&key)
                && ch.payload_hash == latest_op.payload_hash
            {
                if ch.sender == rec.sender && ch.window_id == rec.handle.window_id {
                    perm = Some(ch.challenge.clone());
                } else {
                    elsewhere = true;
                }
            }
            (live, perm, elsewhere)
        };

        json!({
            "ok": true,
            "operation": latest_op,
            "live": live,
            "hostOwnedHere": inspected.host_owned_here,
            "hasActualResult": has_actual_result,
            "governance": governance,
            "permission": permission,
            "permissionElsewhere": permission_elsewhere,
        })
    }

    fn settle_from_execution(
        &self,
        op: &ResourceEditOperation,
    ) -> Result<ResourceEditOperation, &'static str> {
        let ws = &op.target.recipient.workspace_id;
        let actual = self.storage.execution_result(ws, &op.request_id)?;
        let Some(receipt) = execution_receipt(&actual.record, op) else {
            let res = self.storage.apply(
                ws,
                ReduceEvent::Uncertain {
                    request_id: op.request_id.clone(),
                    payload_hash: op.payload_hash.clone(),
                },
            )?;
            let out = res.operation.unwrap_or_else(|| op.clone());
            self.emit_changed(
                ws,
                peer_contract::events::EditChanged {
                    kind: Some("operation".into()),
                    draft_id: Some(out.draft_id.clone()),
                    request_id: Some(out.request_id.clone()),
                    ..Default::default()
                },
            );
            return Ok(out);
        };
        let res = self.storage.apply(
            ws,
            ReduceEvent::Settle {
                request_id: op.request_id.clone(),
                receipt,
            },
        )?;
        let out = res.operation.unwrap_or_else(|| op.clone());
        self.emit_changed(
            ws,
            peer_contract::events::EditChanged {
                kind: Some("operation".into()),
                draft_id: Some(out.draft_id.clone()),
                request_id: Some(out.request_id.clone()),
                ..Default::default()
            },
        );
        Ok(out)
    }

    fn start_submission_execution(
        self: &Arc<Self>,
        ctx: &Arc<ServerContext>,
        rec: &ViewRecord,
        op: &ResourceEditOperation,
    ) -> Result<(), &'static str> {
        let ws = op.target.recipient.workspace_id.clone();
        let req_id = op.request_id.clone();
        let key = (ws.clone(), req_id.clone());

        if op.provider_id != RESOURCE_FILE_REPLACE_PROVIDER {
            return Err("RESOURCE_EDIT_ID_CONFLICT");
        }
        if op.phase != "prepared" {
            return Ok(());
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed {
                return Err("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
            }
            if inner.active_executions.len() >= 64 {
                return Err("RESOURCE_EDIT_EXECUTION_LIMIT");
            }
        }
        let body = self.storage.operation_text(&ws, &req_id)?;
        let started = self.storage.apply(
            &ws,
            ReduceEvent::Start {
                request_id: req_id.clone(),
                payload_hash: op.payload_hash.clone(),
            },
        )?;
        if started.execute != Some(true) {
            return Ok(());
        }
        let running_op = started.operation.unwrap_or_else(|| op.clone());
        let cancel = CancellationToken::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.active_executions.insert(
                key.clone(),
                ActiveExecutionEntry {
                    sender: rec.sender.clone(),
                    cancel: cancel.clone(),
                },
            );
        }
        self.emit_changed(
            &ws,
            peer_contract::events::EditChanged {
                kind: Some("operation".into()),
                draft_id: Some(running_op.draft_id.clone()),
                request_id: Some(running_op.request_id.clone()),
                ..Default::default()
            },
        );

        let svc = Arc::clone(self);
        let ctx_clone = Arc::clone(ctx);
        let rec_clone = rec.clone();
        let proposed_content = body.text;
        let shutdown = ctx.shutdown_token();
        tokio::spawn(async move {
            let occurred_at = now_iso();
            let ws_inner = running_op.target.recipient.workspace_id.clone();
            let req_id_inner = running_op.request_id.clone();

            // Check Bot access policy for this workspace.
            let policy_val = crate::project_bot::read_workspace_access_policy(
                &ctx_clone.config.data_home,
                &ws_inner,
            );
            let policy_ok = policy_val.get("ok").and_then(Value::as_bool) == Some(true)
                && policy_val
                    .get("policy")
                    .and_then(|p| p.get("conversationId"))
                    .and_then(Value::as_str)
                    == Some(running_op.target.recipient.conversation_id.as_str());
            let access_level = policy_val
                .get("policy")
                .and_then(|p| p.get("accessLevel"))
                .and_then(Value::as_str)
                .unwrap_or("ask_before_local")
                .to_owned();
            let policy_revision = policy_val
                .get("policy")
                .and_then(|p| p.get("revision"))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                });

            let target_bound = resolve_submission_target(&ctx_clone, &running_op.target, false);

            let (grant, cancelled) = if cancel.is_cancelled() || shutdown.is_cancelled() {
                (
                    GrantDecision::user_decision(
                        false,
                        policy_revision,
                        Some("execution_cancelled".into()),
                    ),
                    true,
                )
            } else if !policy_ok {
                (
                    GrantDecision::user_decision(
                        false,
                        policy_revision,
                        Some("POLICY_UNAVAILABLE".into()),
                    ),
                    false,
                )
            } else if matches!(access_level.as_str(), "workspace_auto" | "full_access") {
                (GrantDecision::auto_allow(policy_revision), false)
            } else {
                // ask_before_local: issue a permission challenge and await local UI decision.
                let challenge = build_challenge(
                    &running_op,
                    "Apply this exact saved draft to its original file if its base version is unchanged.",
                    DEFAULT_PERMISSION_WAIT_SECS,
                );
                let (tx, rx) = oneshot::channel::<bool>();
                {
                    let mut inner = svc.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.pending_challenges.insert(
                        key.clone(),
                        PendingChallengeEntry {
                            sender: rec_clone.sender.clone(),
                            window_id: rec_clone.handle.window_id.clone(),
                            payload_hash: running_op.payload_hash.clone(),
                            challenge,
                            tx: Some(tx),
                        },
                    );
                }
                svc.emit_changed(
                    &ws_inner,
                    peer_contract::events::EditChanged {
                        kind: Some("operation".into()),
                        draft_id: Some(running_op.draft_id.clone()),
                        request_id: Some(req_id_inner.clone()),
                        ..Default::default()
                    },
                );

                let decision = tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => Err("execution_cancelled"),
                    _ = cancel.cancelled() => Err("execution_cancelled"),
                    _ = tokio::time::sleep(Duration::from_secs(DEFAULT_PERMISSION_WAIT_SECS as u64)) => Err("permission_timeout"),
                    res = rx => match res {
                        Ok(allow) => Ok(allow),
                        Err(_) => Err("permission_cancelled"),
                    },
                };
                {
                    let mut inner = svc.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.pending_challenges.remove(&key);
                }
                match decision {
                    Ok(true) => (
                        GrantDecision::user_decision(true, policy_revision, None),
                        false,
                    ),
                    Ok(false) => (
                        GrantDecision::user_decision(
                            false,
                            policy_revision,
                            Some("permission_denied".into()),
                        ),
                        false,
                    ),
                    Err(reason) => (
                        GrantDecision::user_decision(false, policy_revision, Some(reason.into())),
                        reason == "execution_cancelled",
                    ),
                }
            };

            // Re-verify target right before write if allowed and not cancelled.
            let final_bound = if grant.granted && !cancelled {
                match target_bound {
                    Ok(first) => {
                        match resolve_submission_target(&ctx_clone, &running_op.target, false) {
                            Ok(second)
                                if second.root == first.root && second.path == first.path =>
                            {
                                Ok(second)
                            }
                            Ok(_) => Err("RESOURCE_EDIT_SOURCE_CHANGED"),
                            Err(code) => Err(code),
                        }
                    }
                    Err(code) => Err(code),
                }
            } else {
                target_bound
            };

            let locks = Arc::clone(&svc.locks);
            let op_for_exec = running_op.clone();
            let exec_out = tokio::task::spawn_blocking(move || {
                execute_conditional_file_replace(
                    &locks,
                    &op_for_exec,
                    &proposed_content,
                    final_bound.as_ref().map_err(|c| *c),
                    grant,
                    occurred_at,
                    cancelled,
                )
            })
            .await;

            match exec_out {
                Ok((record, postlude)) => {
                    if svc.storage.record_execution(&ws_inner, &record).is_ok() {
                        let _ = svc.storage.record_execution_postlude(&ws_inner, &postlude);
                        if svc.settle_from_execution(&running_op).is_err() {
                            let _ = svc.storage.apply(
                                &ws_inner,
                                ReduceEvent::Uncertain {
                                    request_id: req_id_inner.clone(),
                                    payload_hash: running_op.payload_hash.clone(),
                                },
                            );
                        }
                    } else {
                        let _ = svc.storage.apply(
                            &ws_inner,
                            ReduceEvent::Uncertain {
                                request_id: req_id_inner.clone(),
                                payload_hash: running_op.payload_hash.clone(),
                            },
                        );
                    }
                }
                Err(_) => {
                    let _ = svc.storage.apply(
                        &ws_inner,
                        ReduceEvent::Uncertain {
                            request_id: req_id_inner.clone(),
                            payload_hash: running_op.payload_hash.clone(),
                        },
                    );
                }
            }

            {
                let mut inner = svc.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.active_executions.remove(&key);
                inner.pending_challenges.remove(&key);
            }
            svc.emit_changed(
                &ws_inner,
                peer_contract::events::EditChanged {
                    kind: Some("operation".into()),
                    draft_id: Some(running_op.draft_id.clone()),
                    request_id: Some(req_id_inner.clone()),
                    ..Default::default()
                },
            );
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // Main RPC Dispatch
    // -----------------------------------------------------------------------

    pub(crate) async fn handle(
        self: &Arc<Self>,
        ctx: &Arc<ServerContext>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let (caller, req) = unwrap_caller_and_payload(ctx, &params);
        if method == "resource_edit.release_sender" {
            let sid = req
                .get("senderId")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .unwrap_or_else(|| caller.sender.sender_id.clone());
            self.remove_sender(ctx.client_id(), &sid);
            return Ok(json!({ "ok": true }));
        }

        if matches!(
            method,
            peer_contract::registry::RESOURCE_EDIT_SUBMIT | "resource_edit.continue_submission"
        ) {
            return Ok(self
                .handle_submit_or_continue(ctx, &caller, method, req)
                .await);
        }

        let svc = Arc::clone(self);
        let ctx_clone = Arc::clone(ctx);
        let method_owned = method.to_owned();
        tokio::task::spawn_blocking(move || {
            svc.handle_blocking(&ctx_clone, &caller, &method_owned, req)
        })
        .await
        .map_err(|_| RpcError::internal_error("resource_edit_rpc worker failed"))
    }

    async fn handle_submit_or_continue(
        self: &Arc<Self>,
        ctx: &Arc<ServerContext>,
        caller: &CallerMeta,
        method: &str,
        req: Value,
    ) -> Value {
        if method == peer_contract::registry::RESOURCE_EDIT_SUBMIT {
            if !check_allowed_keys(&req, &["handle", "writer", "revision", "requestId"]) {
                return fail("RESOURCE_EDIT_INVALID_REQUEST");
            }
            let Some(request_id) = req
                .get("requestId")
                .and_then(Value::as_str)
                .filter(|s| is_token(s))
                .map(str::to_owned)
            else {
                return fail("RESOURCE_EDIT_INVALID_REQUEST");
            };
            let Some(writer) = req.get("writer").and_then(normalize_writer) else {
                return fail("RESOURCE_EDIT_INVALID_REQUEST");
            };
            let Some(revision) = req.get("revision").and_then(Value::as_u64) else {
                return fail("RESOURCE_EDIT_INVALID_REQUEST");
            };
            let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null))
            {
                Ok(r) => r,
                Err(code) => return fail(code),
            };
            match self.bound_operation(&rec, &request_id) {
                Ok(prior) => {
                    if prior.draft_revision != revision {
                        return fail("RESOURCE_EDIT_ID_CONFLICT");
                    }
                    return self.query_operation_status(&rec, &prior);
                }
                Err("RESOURCE_EDIT_OPERATION_MISSING") => {}
                Err(code) => return fail(code),
            }
            if rec.writer.as_ref() != Some(&writer) {
                return fail("RESOURCE_EDIT_STALE_WRITER");
            }
            let (draft, _) = match self
                .storage
                .read_draft(&rec.target.recipient.workspace_id, &rec.handle.draft_id)
            {
                Ok(d) => d,
                Err(code) => return fail(code),
            };
            if draft.target != rec.target {
                return fail("RESOURCE_EDIT_SOURCE_CHANGED");
            }
            if draft.revision != revision {
                return fail("RESOURCE_EDIT_DRAFT_CONFLICT");
            }
            let proposed_version = sha256_prefixed(draft.text.as_bytes());
            let reserved = match self.storage.apply(
                &draft.target.recipient.workspace_id,
                ReduceEvent::Reserve {
                    request_id: request_id.clone(),
                    draft_id: draft.id.clone(),
                    revision: draft.revision,
                    writer,
                    provider_id: RESOURCE_FILE_REPLACE_PROVIDER.into(),
                    proposed_version,
                },
            ) {
                Ok(r) => r,
                Err(code) => return fail(code),
            };
            let Some(op) = reserved.operation else {
                return fail("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
            };
            if reserved.changed
                && let Err(code) = self.start_submission_execution(ctx, &rec, &op)
            {
                return fail(code);
            }
            return self.query_operation_status(&rec, &op);
        }

        // resource_edit.continue_submission
        if !check_allowed_keys(&req, &["handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        if let Err(code) = self.start_submission_execution(ctx, &rec, &op) {
            return fail(code);
        }
        self.query_operation_status(&rec, &op)
    }

    fn handle_blocking(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        method: &str,
        req: Value,
    ) -> Value {
        match method {
            peer_contract::registry::RESOURCE_EDIT_OPEN => self.handle_open(ctx, caller, req),
            "resource_edit.resume" => self.handle_resume(ctx, caller, req),
            "resource_edit.cancel_open" => self.handle_cancel_open(caller, req),
            "resource_edit.read" => self.handle_read(ctx, caller, req),
            peer_contract::registry::RESOURCE_EDIT_ACQUIRE => self.handle_acquire(ctx, caller, req),
            peer_contract::registry::RESOURCE_EDIT_SAVE => self.handle_save(ctx, caller, req),
            peer_contract::registry::RESOURCE_EDIT_DISCARD => self.handle_discard(ctx, caller, req),
            peer_contract::registry::RESOURCE_EDIT_CLOSE => self.handle_close(ctx, caller, req),
            peer_contract::registry::RESOURCE_EDIT_LIST => self.handle_list(ctx, caller, req),
            "resource_edit.history" => self.handle_history(ctx, caller, req),
            "resource_edit.snapshot" => self.handle_snapshot(ctx, caller, req),
            "resource_edit.cleanup" => self.handle_cleanup(ctx, caller, req),
            "resource_edit.archive" => self.handle_archive(ctx, caller, req),
            "resource_edit.clear_delivery" => self.handle_clear_delivery(ctx, caller, req),
            "resource_edit.operation_status" => self.handle_operation_status(ctx, caller, req),
            "resource_edit.reconcile_submission" => {
                self.handle_reconcile_submission(ctx, caller, req)
            }
            "resource_edit.cancel_submission" => self.handle_cancel_submission(ctx, caller, req),
            "resource_edit.decide_submission_permission" => {
                self.handle_decide_submission_permission(ctx, caller, req)
            }
            "resource_edit.execution" => self.handle_execution(ctx, caller, req),
            "resource_edit.submission" => self.handle_submission(ctx, caller, req),
            _ => fail("RESOURCE_EDIT_INVALID_REQUEST"),
        }
    }

    fn handle_open(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["requestId", "source"])
            || !matches!(caller.role.as_str(), "main" | "resource")
        {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
            .map(str::to_owned)
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(source) = req.get("source").and_then(normalize_source) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let req_key = json!(["open", source.to_json()]).to_string();
        let req_map_key = (caller.sender.clone(), request_id.clone());

        // Check idempotent prior request.
        let cancel_token = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed {
                return fail("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
            }
            if let Some(prior) = inner.open_requests.get(&req_map_key) {
                if prior.key != req_key {
                    return fail("RESOURCE_EDIT_ID_CONFLICT");
                }
                if let Some(ref handle) = prior.handle {
                    let raw = serde_json::to_value(handle).unwrap_or(Value::Null);
                    drop(inner);
                    return self.handle_read(ctx, caller, raw);
                }
                return fail("RESOURCE_EDIT_VIEW_EXPIRED");
            }
            let sender_in_flight = inner
                .open_requests
                .iter()
                .filter(|((s, _), r)| *s == caller.sender && r.in_flight)
                .count();
            let total_in_flight = inner.open_requests.values().filter(|r| r.in_flight).count();
            if sender_in_flight >= 16 || total_in_flight >= 64 {
                return fail("RESOURCE_EDIT_VIEW_LIMIT");
            }
            let tok = CancellationToken::new();
            inner.open_requests.insert(
                req_map_key.clone(),
                OpenRequestRecord {
                    key: req_key,
                    handle: None,
                    cancelled: false,
                    in_flight: true,
                    cancel_token: tok.clone(),
                },
            );
            tok
        };

        let result: Result<(ResourceEditViewHandle, ResourceTextDraft), &'static str> = (|| {
            if cancel_token.is_cancelled() {
                return Err("RESOURCE_EDIT_OPEN_CANCELLED");
            }
            let (target, content) = capture_source(ctx, caller, &source)?;
            if cancel_token.is_cancelled() {
                return Err("RESOURCE_EDIT_OPEN_CANCELLED");
            }
            let ws_id = target.recipient.workspace_id.clone();
            let applied = self.storage.apply(
                &ws_id,
                ReduceEvent::Open {
                    id: uuid::Uuid::new_v4().to_string(),
                    target,
                    base_text: content,
                },
            )?;
            let draft = applied.draft.ok_or("RESOURCE_EDIT_SOURCE_UNAVAILABLE")?;
            if cancel_token.is_cancelled() {
                return Err("RESOURCE_EDIT_OPEN_CANCELLED");
            }
            let handle = self.attach_view(ctx, caller, &draft, Some(source))?;
            Ok((handle, draft))
        })(
        );

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_cancelled = inner
            .open_requests
            .get(&req_map_key)
            .is_some_and(|r| r.cancelled);
        match result {
            Ok((handle, draft)) => {
                if was_cancelled {
                    let _ = self.retire_view_locked(&mut inner, &handle.view_id);
                    if let Some(entry) = inner.open_requests.get_mut(&req_map_key) {
                        entry.in_flight = false;
                        entry.handle = None;
                    }
                    return fail("RESOURCE_EDIT_OPEN_CANCELLED");
                }
                if let Some(entry) = inner.open_requests.get_mut(&req_map_key) {
                    entry.in_flight = false;
                    entry.handle = Some(handle.clone());
                }
                Self::prune_open_requests(&mut inner, &caller.sender);
                json!({ "ok": true, "handle": handle, "draft": draft })
            }
            Err(code) => {
                if let Some(entry) = inner.open_requests.get_mut(&req_map_key) {
                    entry.in_flight = false;
                }
                Self::prune_open_requests(&mut inner, &caller.sender);
                fail(code)
            }
        }
    }

    fn handle_resume(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["requestId", "workspaceId", "draftId", "source"])
            || !matches!(caller.role.as_str(), "main" | "resource")
        {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
            .map(str::to_owned)
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(workspace_id) = req
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
            .map(str::to_owned)
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(draft_id) = req
            .get("draftId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
            .map(str::to_owned)
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let source = match req.get("source") {
            None => None,
            Some(v) if v.is_null() => None,
            Some(v) => match normalize_source(v) {
                Some(s) => Some(s),
                None => return fail("RESOURCE_EDIT_INVALID_REQUEST"),
            },
        };
        if caller.role == "resource" && !matches!(source, Some(ResourceEditSource::Native { .. })) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let req_key = json!([
            "resume",
            workspace_id,
            draft_id,
            source.as_ref().map(|s| s.to_json())
        ])
        .to_string();
        let req_map_key = (caller.sender.clone(), request_id);

        let cancel_token = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed {
                return fail("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
            }
            if let Some(prior) = inner.open_requests.get(&req_map_key) {
                if prior.key != req_key {
                    return fail("RESOURCE_EDIT_ID_CONFLICT");
                }
                if let Some(ref handle) = prior.handle {
                    let raw = serde_json::to_value(handle).unwrap_or(Value::Null);
                    drop(inner);
                    return self.handle_read(ctx, caller, raw);
                }
                return fail("RESOURCE_EDIT_VIEW_EXPIRED");
            }
            let tok = CancellationToken::new();
            inner.open_requests.insert(
                req_map_key.clone(),
                OpenRequestRecord {
                    key: req_key,
                    handle: None,
                    cancelled: false,
                    in_flight: true,
                    cancel_token: tok.clone(),
                },
            );
            tok
        };

        let result: Result<(ResourceEditViewHandle, ResourceTextDraft), &'static str> = (|| {
            let Some(owner_cid) = current_owner_conversation(ctx, &workspace_id) else {
                return Err("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
            };
            let (draft, _) = self.storage.read_draft(&workspace_id, &draft_id)?;
            if draft.target.recipient.conversation_id != owner_cid {
                return Err("RESOURCE_EDIT_RECIPIENT_CHANGED");
            }
            if let Some(ref src) = source {
                let (current_target, _) = capture_source(ctx, caller, src)?;
                if current_target.recipient.workspace_id != workspace_id
                    || current_target.base.resource_id != draft.target.base.resource_id
                {
                    return Err("RESOURCE_EDIT_SOURCE_CHANGED");
                }
            }
            if cancel_token.is_cancelled() {
                return Err("RESOURCE_EDIT_OPEN_CANCELLED");
            }
            let handle = self.attach_view(ctx, caller, &draft, source)?;
            Ok((handle, draft))
        })(
        );

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_cancelled = inner
            .open_requests
            .get(&req_map_key)
            .is_some_and(|r| r.cancelled);
        match result {
            Ok((handle, draft)) => {
                if was_cancelled {
                    let _ = self.retire_view_locked(&mut inner, &handle.view_id);
                    if let Some(entry) = inner.open_requests.get_mut(&req_map_key) {
                        entry.in_flight = false;
                        entry.handle = None;
                    }
                    return fail("RESOURCE_EDIT_OPEN_CANCELLED");
                }
                if let Some(entry) = inner.open_requests.get_mut(&req_map_key) {
                    entry.in_flight = false;
                    entry.handle = Some(handle.clone());
                }
                Self::prune_open_requests(&mut inner, &caller.sender);
                json!({ "ok": true, "handle": handle, "draft": draft })
            }
            Err(code) => {
                if let Some(entry) = inner.open_requests.get_mut(&req_map_key) {
                    entry.in_flight = false;
                }
                Self::prune_open_requests(&mut inner, &caller.sender);
                fail(code)
            }
        }
    }

    fn prune_open_requests(inner: &mut ServiceInner, sender: &SenderKey) {
        let count = inner
            .open_requests
            .keys()
            .filter(|(s, _)| s == sender)
            .count();
        if count <= 128 {
            return;
        }
        let disposable: Vec<(SenderKey, String)> = inner
            .open_requests
            .iter()
            .filter(|((s, _), r)| {
                s == sender
                    && !r.in_flight
                    && r.handle
                        .as_ref()
                        .is_none_or(|h| !inner.views.contains_key(&h.view_id))
            })
            .take(count - 128)
            .map(|(k, _)| k.clone())
            .collect();
        for k in disposable {
            inner.open_requests.remove(&k);
        }
    }

    fn handle_cancel_open(&self, caller: &CallerMeta, req: Value) -> Value {
        if !matches!(caller.role.as_str(), "main" | "resource") {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let req_id_opt = req
            .as_str()
            .or_else(|| req.get("requestId").and_then(Value::as_str))
            .filter(|s| is_token(s))
            .map(str::to_owned);
        let Some(request_id) = req_id_opt else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let mut notice = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = inner
                .open_requests
                .get_mut(&(caller.sender.clone(), request_id))
            else {
                return fail("RESOURCE_EDIT_VIEW_EXPIRED");
            };
            entry.cancelled = true;
            entry.cancel_token.cancel();
            if let Some(handle) = entry.handle.take()
                && let Some((ws, did, true)) = self.retire_view_locked(&mut inner, &handle.view_id)
            {
                notice = Some((ws, did));
            }
        }
        if let Some((ws, did)) = notice {
            self.emit_changed(
                &ws,
                peer_contract::events::EditChanged {
                    kind: Some("writer".into()),
                    draft_id: Some(did.clone()),
                    ..Default::default()
                },
            );
        }
        json!({ "ok": true })
    }

    fn handle_read(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        let handle_val = if req.get("handle").is_some() {
            req.get("handle").unwrap()
        } else {
            &req
        };
        let rec = match self.locate_view(ctx, caller, handle_val) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        self.read_view_record(&rec)
    }

    fn handle_acquire(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "takeover"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let takeover = match req.get("takeover") {
            None => false,
            Some(v) => match v.as_bool() {
                Some(b) => b,
                None => return fail("RESOURCE_EDIT_INVALID_REQUEST"),
            },
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let token = rec
            .writer
            .as_ref()
            .map(|w| w.token.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let ws = rec.target.recipient.workspace_id.clone();
        let acquired = match self.storage.apply(
            &ws,
            ReduceEvent::Acquire {
                draft_id: rec.handle.draft_id.clone(),
                view_id: rec.handle.view_id.clone(),
                window_id: rec.handle.window_id.clone(),
                generation: json!(rec.handle.generation),
                token,
                takeover,
            },
        ) {
            Ok(a) => a,
            Err(code) => return fail(code),
        };
        let Some(writer) = acquired.writer else {
            return fail("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
        };
        let Some(draft) = acquired.draft else {
            return fail("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
        };
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for (vid, v) in inner.views.iter_mut() {
                if v.target.recipient.workspace_id == ws && v.handle.draft_id == rec.handle.draft_id
                {
                    if *vid == rec.handle.view_id {
                        v.writer = Some(writer.clone());
                    } else {
                        v.writer = None;
                    }
                }
            }
        }
        self.emit_changed(
            &ws,
            peer_contract::events::EditChanged {
                kind: Some("writer".into()),
                draft_id: Some(rec.handle.draft_id.clone()),
                writer_view_id: Some(rec.handle.view_id.clone()),
                ..Default::default()
            },
        );
        json!({
            "ok": true,
            "handle": rec.handle,
            "draft": draft,
            "writer": writer,
        })
    }

    fn handle_save(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "writer", "revision", "text"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(revision) = req.get("revision").and_then(Value::as_u64) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(text) = req
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| valid_resource_edit_text(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let Some(writer) = req.get("writer").and_then(normalize_writer) else {
            return fail("RESOURCE_EDIT_STALE_WRITER");
        };
        if rec.writer.as_ref() != Some(&writer) {
            return fail("RESOURCE_EDIT_STALE_WRITER");
        }
        let ws = rec.target.recipient.workspace_id.clone();
        let res = match self.storage.apply(
            &ws,
            ReduceEvent::Edit {
                draft_id: rec.handle.draft_id.clone(),
                revision,
                writer,
                text: text.to_owned(),
            },
        ) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let Some(draft) = res.draft else {
            return fail("RESOURCE_EDIT_SOURCE_UNAVAILABLE");
        };
        self.emit_changed(
            &ws,
            peer_contract::events::EditChanged {
                kind: Some("saved".into()),
                draft_id: Some(draft.id.clone()),
                revision: Some(draft.revision),
                ..Default::default()
            },
        );
        json!({
            "ok": true,
            "saved": {
                "draftId": draft.id,
                "revision": draft.revision,
                "updatedAt": draft.updated_at,
                "textVersion": sha256_prefixed(draft.text.as_bytes()),
            },
        })
    }

    fn handle_discard(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "writer", "revision"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(revision) = req.get("revision").and_then(Value::as_u64) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let Some(writer) = req.get("writer").and_then(normalize_writer) else {
            return fail("RESOURCE_EDIT_STALE_WRITER");
        };
        if rec.writer.as_ref() != Some(&writer) {
            return fail("RESOURCE_EDIT_STALE_WRITER");
        }
        let ws = rec.target.recipient.workspace_id.clone();
        let draft_id = rec.handle.draft_id.clone();
        if let Err(code) = self.storage.apply(
            &ws,
            ReduceEvent::Discard {
                draft_id: draft_id.clone(),
                revision,
                writer,
            },
        ) {
            return fail(code);
        }
        self.emit_changed(
            &ws,
            peer_contract::events::EditChanged {
                kind: Some("discarded".into()),
                draft_id: Some(draft_id.clone()),
                ..Default::default()
            },
        );
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let matching: Vec<String> = inner
                .views
                .iter()
                .filter(|(_, v)| {
                    v.target.recipient.workspace_id == ws && v.handle.draft_id == draft_id
                })
                .map(|(k, _)| k.clone())
                .collect();
            for vid in matching {
                let _ = self.retire_view_locked(&mut inner, &vid);
            }
        }
        json!({ "ok": true })
    }

    fn handle_close(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        let handle_val = if req.get("handle").is_some() {
            req.get("handle").unwrap()
        } else {
            &req
        };
        let rec = match self.locate_view(ctx, caller, handle_val) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let notice = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.retire_view_locked(&mut inner, &rec.handle.view_id)
        };
        if let Some((ws, did, true)) = notice {
            self.emit_changed(
                &ws,
                peer_contract::events::EditChanged {
                    kind: Some("writer".into()),
                    draft_id: Some(did.clone()),
                    ..Default::default()
                },
            );
        }
        json!({ "ok": true })
    }

    fn handle_list(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["workspaceId", "handle", "cursor", "limit"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some((cursor, limit)) = valid_page(&req) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let (ws, recipient, bound_view) = match self.resolve_scope(ctx, caller, &req) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let inspected = match self.storage.inspect(&ws) {
            Ok(i) => i,
            Err(code) => return fail(code),
        };
        let drafts: Vec<Value> = inspected
            .manifest
            .drafts
            .iter()
            .filter(|d| Self::belongs_to_scope(&d.target, &recipient, bound_view.as_ref()))
            .map(|d| {
                json!({
                    "id": d.id,
                    "target": d.target,
                    "revision": d.revision,
                    "createdAt": d.created_at,
                    "updatedAt": d.updated_at,
                    "hasChanges": d.base_blob != d.text_blob,
                })
            })
            .collect();

        let mut all_ops: Vec<&ResourceEditOperation> =
            inspected.manifest.all_operations().collect();
        let stale_drafts = inspected
            .manifest
            .drafts
            .iter()
            .filter(|d| d.target.recipient != recipient)
            .count();
        let stale_ops = all_ops
            .iter()
            .filter(|op| op.target.recipient != recipient)
            .count();

        let mut rows: Vec<&ResourceEditOperation> = all_ops
            .drain(..)
            .filter(|op| Self::belongs_to_scope(&op.target, &recipient, bound_view.as_ref()))
            .collect();
        rows.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.request_id.cmp(&b.request_id))
        });

        let offset = match cursor {
            None => 0,
            Some(c) => match rows.iter().position(|op| op.request_id == c) {
                Some(idx) => idx + 1,
                None => return fail("RESOURCE_EDIT_CURSOR_EXPIRED"),
            },
        };
        let end = (offset + limit).min(rows.len());
        let page_ops: Vec<&ResourceEditOperation> = rows[offset..end].to_vec();
        let next_cursor = if end < rows.len() {
            page_ops.last().map(|op| op.request_id.clone())
        } else {
            None
        };
        json!({
            "ok": true,
            "drafts": drafts,
            "operations": page_ops,
            "nextCursor": next_cursor,
            "staleCount": stale_drafts + stale_ops,
        })
    }

    fn handle_history(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["workspaceId", "handle", "cursor", "limit"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some((cursor, limit)) = valid_page(&req) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let (ws, recipient, bound_view) = match self.resolve_scope(ctx, caller, &req) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let (items, _total, next_cursor) =
            match self.storage.list_snapshots(&ws, cursor.as_deref(), limit) {
                Ok(v) => v,
                Err(code) => return fail(code),
            };
        let mut allowed_items = Vec::new();
        let mut unavailable = 0usize;
        for snap in items {
            if Self::belongs_to_scope(&snap.target, &recipient, bound_view.as_ref())
                && can_read_retained(ctx, caller, &snap.target, bound_view.as_ref())
            {
                allowed_items.push(snap);
            } else {
                unavailable += 1;
            }
        }
        json!({
            "ok": true,
            "items": allowed_items,
            "nextCursor": next_cursor,
            "unavailableCount": unavailable,
        })
    }

    fn handle_snapshot(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["workspaceId", "handle", "id"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(id) = req
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let (ws, recipient, bound_view) = match self.resolve_scope(ctx, caller, &req) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let info = match self.storage.snapshot_info(&ws, id) {
            Ok(s) => s,
            Err(code) => return fail(code),
        };
        if !Self::belongs_to_scope(&info.target, &recipient, bound_view.as_ref())
            || !can_read_retained(ctx, caller, &info.target, bound_view.as_ref())
        {
            return fail("RESOURCE_EDIT_SCOPE_DENIED");
        }
        match self.storage.read_snapshot(&ws, id) {
            Ok((snap, Some(content))) => json!({
                "ok": true,
                "snapshot": snap,
                "content": content,
            }),
            Ok((snap, None)) => json!({
                "ok": false,
                "code": "RESOURCE_EDIT_BODY_CLEANED",
                "snapshot": snap,
            }),
            Err(code) => fail(code),
        }
    }

    fn handle_cleanup(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["workspaceId", "handle", "requestIds"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(arr) = req.get("requestIds").and_then(Value::as_array) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        if arr.len() > 64 {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let mut req_ids = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(s) = item.as_str().filter(|s| is_token(s)) else {
                return fail("RESOURCE_EDIT_INVALID_REQUEST");
            };
            req_ids.push(s.to_owned());
        }
        let (ws, recipient, bound_view) = match self.resolve_scope(ctx, caller, &req) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let inspected = match self.storage.inspect(&ws) {
            Ok(i) => i,
            Err(code) => return fail(code),
        };
        for id in &req_ids {
            let in_scope = inspected.manifest.all_operations().any(|op| {
                op.request_id == *id
                    && Self::belongs_to_scope(&op.target, &recipient, bound_view.as_ref())
            });
            if !in_scope {
                return fail("RESOURCE_EDIT_SCOPE_DENIED");
            }
        }
        match self.storage.cleanup(&ws, &req_ids) {
            Ok(removed_bytes) => {
                self.emit_changed(
                    &ws,
                    peer_contract::events::EditChanged {
                        kind: Some("history".into()),
                        ..Default::default()
                    },
                );
                json!({ "ok": true, "removedBytes": removed_bytes })
            }
            Err(code) => fail(code),
        }
    }

    fn handle_archive(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["workspaceId", "handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let (ws, recipient, bound_view) = match self.resolve_scope(ctx, caller, &req) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let inspected = match self.storage.inspect(&ws) {
            Ok(i) => i,
            Err(code) => return fail(code),
        };
        let in_scope = inspected.manifest.all_operations().any(|op| {
            op.request_id == request_id
                && Self::belongs_to_scope(&op.target, &recipient, bound_view.as_ref())
        });
        if !in_scope {
            return fail("RESOURCE_EDIT_SCOPE_DENIED");
        }
        match self.storage.apply(
            &ws,
            ReduceEvent::Archive {
                request_id: request_id.to_owned(),
            },
        ) {
            Ok(_) => {
                self.emit_changed(
                    &ws,
                    peer_contract::events::EditChanged {
                        kind: Some("history".into()),
                        ..Default::default()
                    },
                );
                json!({ "ok": true })
            }
            Err(code) => fail(code),
        }
    }

    fn handle_clear_delivery(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["workspaceId", "handle", "id"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(id) = req
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let (ws, recipient, bound_view) = match self.resolve_scope(ctx, caller, &req) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let info = match self.storage.snapshot_info(&ws, id) {
            Ok(s) => s,
            Err(code) => return fail(code),
        };
        if info.purpose != "delivery"
            || !Self::belongs_to_scope(&info.target, &recipient, bound_view.as_ref())
        {
            return fail("RESOURCE_EDIT_SCOPE_DENIED");
        }
        match self.storage.clear_delivery(&ws, id) {
            Ok((_, removed_bytes)) => {
                self.emit_changed(
                    &ws,
                    peer_contract::events::EditChanged {
                        kind: Some("history".into()),
                        ..Default::default()
                    },
                );
                json!({ "ok": true, "removedBytes": removed_bytes })
            }
            Err(code) => fail(code),
        }
    }

    fn handle_operation_status(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        req: Value,
    ) -> Value {
        if !check_allowed_keys(&req, &["handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        self.query_operation_status(&rec, &op)
    }

    fn handle_reconcile_submission(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        req: Value,
    ) -> Value {
        if !check_allowed_keys(&req, &["handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        let ws = &op.target.recipient.workspace_id;

        match self.storage.execution_result(ws, request_id) {
            Ok(_) => {
                if let Err(code) = self.settle_from_execution(&op) {
                    return fail(code);
                }
            }
            Err("RESOURCE_EDIT_EXECUTION_MISSING") => {}
            Err(code) => return fail(code),
        }

        let inspected = match self.storage.inspect(ws) {
            Ok(i) => i,
            Err(code) => return fail(code),
        };
        let Some(mut latest) = inspected
            .manifest
            .all_operations()
            .find(|o| o.request_id == request_id)
            .cloned()
        else {
            return fail("RESOURCE_EDIT_OPERATION_MISSING");
        };
        let live = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .active_executions
                .contains_key(&(ws.clone(), request_id.to_owned()))
        };
        if latest.phase == "running"
            && !live
            && inspected.host_owned_here
            && let Ok(applied) = self.storage.apply(
                ws,
                ReduceEvent::Uncertain {
                    request_id: latest.request_id.clone(),
                    payload_hash: latest.payload_hash.clone(),
                },
            )
            && let Some(next) = applied.operation
        {
            latest = next;
            self.emit_changed(
                ws,
                peer_contract::events::EditChanged {
                    kind: Some("operation".into()),
                    draft_id: Some(latest.draft_id.clone()),
                    request_id: Some(latest.request_id.clone()),
                    ..Default::default()
                },
            );
        }

        let observation = match resolve_submission_target(ctx, &latest.target, true) {
            Ok(found) if found.resource_id == latest.target.base.resource_id => {
                match found.content_version.as_deref() {
                    Some(v) if v == latest.proposed_version => "matches_proposed",
                    Some(v) if v == latest.target.base.content_version => "matches_base",
                    Some(_) => "changed",
                    None => "unavailable",
                }
            }
            _ => "unavailable",
        };
        let mut status = self.query_operation_status(&rec, &latest);
        if status.get("ok").and_then(Value::as_bool) == Some(true) {
            status["observation"] = json!(observation);
        }
        status
    }

    fn handle_cancel_submission(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        req: Value,
    ) -> Value {
        if !check_allowed_keys(&req, &["handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        let ws = op.target.recipient.workspace_id.clone();
        if op.phase == "settled" {
            return self.query_operation_status(&rec, &op);
        }
        if op.phase == "prepared" {
            match self.storage.apply(
                &ws,
                ReduceEvent::Withdraw {
                    request_id: op.request_id.clone(),
                    payload_hash: op.payload_hash.clone(),
                },
            ) {
                Ok(res) => {
                    let next = res.operation.unwrap_or(op);
                    self.emit_changed(
                        &ws,
                        peer_contract::events::EditChanged {
                            kind: Some("operation".into()),
                            draft_id: Some(next.draft_id.clone()),
                            request_id: Some(next.request_id.clone()),
                            ..Default::default()
                        },
                    );
                    return self.query_operation_status(&rec, &next);
                }
                Err(code) => return fail(code),
            }
        }

        let key = (ws.clone(), op.request_id.clone());
        let cancelled = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ch) = inner.pending_challenges.remove(&key)
                && let Some(tx) = ch.tx
            {
                let _ = tx.send(false);
            }
            if let Some(entry) = inner.active_executions.get(&key) {
                entry.cancel.cancel();
                true
            } else {
                false
            }
        };
        if !cancelled {
            return fail("RESOURCE_EDIT_NO_LIVE_EXECUTION");
        }
        self.query_operation_status(&rec, &op)
    }

    fn handle_decide_submission_permission(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        req: Value,
    ) -> Value {
        if !check_allowed_keys(
            &req,
            &["handle", "requestId", "challengeId", "argsDigest", "allow"],
        ) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(challenge_id) = req
            .get("challengeId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(args_digest) = req
            .get("argsDigest")
            .and_then(Value::as_str)
            .filter(|s| is_digest(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let Some(allow) = req.get("allow").and_then(Value::as_bool) else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        let key = (
            op.target.recipient.workspace_id.clone(),
            op.request_id.clone(),
        );
        let tx = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let valid = inner.pending_challenges.get(&key).is_some_and(|ch| {
                ch.sender == rec.sender
                    && ch.window_id == rec.handle.window_id
                    && ch.payload_hash == op.payload_hash
                    && ch.challenge.challenge_id == challenge_id
                    && ch.challenge.args_digest == args_digest
                    && chrono::DateTime::parse_from_rfc3339(&ch.challenge.deadline_at)
                        .is_ok_and(|dt| chrono::Utc::now() < dt.with_timezone(&chrono::Utc))
            });
            if !valid {
                return fail("RESOURCE_EDIT_PERMISSION_EXPIRED");
            }
            inner
                .pending_challenges
                .remove(&key)
                .and_then(|mut ch| ch.tx.take())
        };
        match tx {
            Some(sender) => {
                if sender.send(allow).is_ok() {
                    json!({ "ok": true })
                } else {
                    fail("RESOURCE_EDIT_PERMISSION_EXPIRED")
                }
            }
            None => fail("RESOURCE_EDIT_PERMISSION_EXPIRED"),
        }
    }

    fn handle_execution(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        if let Err(code) = resolve_submission_target(ctx, &op.target, false) {
            return fail(code);
        }
        match self
            .storage
            .execution_result(&op.target.recipient.workspace_id, &op.request_id)
        {
            Ok(found) => json!({
                "ok": true,
                "record": found.record,
                "postlude": found.postlude,
            }),
            Err(code) => fail(code),
        }
    }

    fn handle_submission(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "requestId"]) {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_token(s))
        else {
            return fail("RESOURCE_EDIT_INVALID_REQUEST");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let op = match self.bound_operation(&rec, request_id) {
            Ok(o) => o,
            Err(code) => return fail(code),
        };
        match self
            .storage
            .operation_text(&op.target.recipient.workspace_id, &op.request_id)
        {
            Ok(found) => json!({
                "ok": true,
                "operation": found.operation,
                "baseText": found.base_text,
                "text": found.text,
            }),
            Err(code) => fail(code),
        }
    }
}
