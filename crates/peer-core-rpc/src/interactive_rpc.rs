//! Pillar 3 (ADR 165 Wave 3A): InteractiveResults / OpenUI and ResourcePresentation
//! RPC domain (12 channels + native resource-window helpers).
//!
//! Operates directly over `<data_home>/project-runtime/<ws>/interactive-results/store.sqlite`
//! (`user_version = 5`) and uses the pure Rust OpenUI engine (`openui.rs`), formally
//! abolishing all reverse interactive validation callbacks to Electron!

pub(crate) mod openui;

use crate::{protocol::RpcError, server::ServerContext};
use openui::{describe_state_sync, validate_draft_sync, validate_state};
use peer_protocol::interactive_result::{
    INTERACTIVE_RESULT_PREFIX, InteractiveOwner, InteractiveResultReference,
    interactive_canonical_json, interactive_digest, interactive_json_digest, interactive_token,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_VIEWS: usize = 32;
const CATEGORY_HISTORY: &str = "interactive-window-history";
const CATEGORY_LAYOUT: &str = "mixed-resource-layout";
const RETIRED_FOLLOWUP: &str = "interactive-followup-retired";

fn fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn check_allowed_keys(val: &Value, allowed: &[&str]) -> bool {
    val.as_object()
        .is_some_and(|obj| obj.keys().all(|k| allowed.contains(&k.as_str())))
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

fn canonical_eq(a: &Value, b: &Value) -> bool {
    interactive_canonical_json(a).ok() == interactive_canonical_json(b).ok()
}

fn encode_json(v: &Value) -> Result<String, &'static str> {
    interactive_canonical_json(v).map_err(|_| "interactive_storage_corrupt")
}

fn digest_json(v: &Value) -> Result<String, &'static str> {
    interactive_json_digest(v).map_err(|_| "interactive_storage_corrupt")
}

fn normalize_owner(raw: &Value) -> Option<InteractiveOwner> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(raw, &["workspaceId", "conversationId"]) {
        return None;
    }
    let ws = obj.get("workspaceId")?.as_str()?;
    let cid = obj.get("conversationId")?.as_str()?;
    if !interactive_token(ws) || !interactive_token(cid) {
        return None;
    }
    Some(InteractiveOwner {
        workspace_id: ws.to_owned(),
        conversation_id: cid.to_owned(),
    })
}

fn normalize_reference(raw: &Value) -> Option<InteractiveResultReference> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(raw, &["owner", "resultId", "contentVersion"]) {
        return None;
    }
    let owner = normalize_owner(obj.get("owner")?)?;
    let result_id = obj.get("resultId")?.as_str()?;
    let content_version = obj.get("contentVersion")?.as_str()?;
    let reference = InteractiveResultReference {
        owner,
        result_id: result_id.to_owned(),
        content_version: content_version.to_owned(),
    };
    reference.is_valid().then_some(reference)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ViewHandle {
    view_id: String,
    window_id: String,
    generation: String,
}

impl ViewHandle {
    fn to_json(&self) -> Value {
        json!({
            "viewId": self.view_id,
            "windowId": self.window_id,
            "generation": self.generation,
        })
    }
}

fn normalize_view_handle(raw: &Value) -> Option<ViewHandle> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(raw, &["viewId", "windowId", "generation"]) {
        return None;
    }
    let view_id = obj.get("viewId")?.as_str()?;
    let window_id = obj.get("windowId")?.as_str()?;
    let generation = obj.get("generation")?.as_str()?;
    if !interactive_token(view_id)
        || !interactive_token(window_id)
        || !interactive_token(generation)
    {
        return None;
    }
    Some(ViewHandle {
        view_id: view_id.to_owned(),
        window_id: window_id.to_owned(),
        generation: generation.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WriterToken {
    view_id: String,
    generation: String,
    token: String,
}

impl WriterToken {
    fn to_json(&self) -> Value {
        json!({
            "viewId": self.view_id,
            "generation": self.generation,
            "token": self.token,
        })
    }
}

fn normalize_writer(raw: &Value) -> Option<WriterToken> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(raw, &["viewId", "generation", "token"]) {
        return None;
    }
    let view_id = obj.get("viewId")?.as_str()?;
    let generation = obj.get("generation")?.as_str()?;
    let token = obj.get("token")?.as_str()?;
    if !interactive_token(view_id) || !interactive_token(generation) || !interactive_token(token) {
        return None;
    }
    Some(WriterToken {
        view_id: view_id.to_owned(),
        generation: generation.to_owned(),
        token: token.to_owned(),
    })
}

fn is_numeric_draft(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.parse::<f64>().is_ok_and(f64::is_finite)
}

fn interactive_reading_source_binding(
    owner: &InteractiveOwner,
    reference: &InteractiveResultReference,
) -> Result<String, &'static str> {
    if *owner != reference.owner {
        return Err("interactive_scope_denied");
    }
    let val = json!([
        "peer-interactive-reading-source-1",
        serde_json::to_value(owner).map_err(|_| "interactive_scope_denied")?,
        serde_json::to_value(reference).map_err(|_| "interactive_scope_denied")?,
    ]);
    digest_json(&val)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SenderKey {
    client_id: u64,
    sender_id: String,
}

#[derive(Debug, Clone)]
struct CallerMeta {
    sender: SenderKey,
    role: String,
    native_reference: Option<InteractiveResultReference>,
}

fn unwrap_caller_and_payload(ctx: &ServerContext, params: &Value) -> (CallerMeta, Value) {
    let client_id = ctx.client_id();
    let default_sender = format!("client-{client_id}");

    if let Some(obj) = params.as_object()
        && obj.contains_key("request")
        && obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "request" | "senderId" | "senderRole" | "nativeReference"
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
        let native_reference = obj.get("nativeReference").and_then(normalize_reference);
        let payload = obj.get("request").cloned().unwrap_or(Value::Null);
        return (
            CallerMeta {
                sender: SenderKey {
                    client_id,
                    sender_id,
                },
                role,
                native_reference,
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
            native_reference: None,
        },
        params.clone(),
    )
}

fn current_owner_of(ctx: &ServerContext, workspace_id: &str) -> Option<InteractiveOwner> {
    let profile = ctx.project_host.host().profiles().read(workspace_id)?;
    if !profile.is_active() {
        return None;
    }
    let cid = profile.agent_conversation_id?;
    if !interactive_token(&cid) || !interactive_token(workspace_id) {
        return None;
    }
    Some(InteractiveOwner {
        workspace_id: workspace_id.to_owned(),
        conversation_id: cid,
    })
}

fn has_owner_replacement(ctx: &ServerContext, owner: &InteractiveOwner) -> bool {
    current_owner_of(ctx, &owner.workspace_id).is_some_and(|cur| cur != *owner)
}

#[derive(Clone)]
struct InteractiveViewRecord {
    sender: SenderKey,
    role: String,
    reference: InteractiveResultReference,
    handle: ViewHandle,
    request_id: String,
    writer: Option<WriterToken>,
    owner_replaced: bool,
}

#[derive(Clone)]
struct RetiredViewRecord {
    sender: SenderKey,
    handle: ViewHandle,
    writer: Option<WriterToken>,
}

struct ServiceInner {
    disposed: bool,
    views: HashMap<String, InteractiveViewRecord>,
    retired: HashMap<String, RetiredViewRecord>,
    open_requests: HashMap<(SenderKey, String), (InteractiveResultReference, ViewHandle)>,
    layout_owners: HashMap<SenderKey, HashSet<String>>,
    touched_workspaces: HashSet<String>,
}

pub(crate) struct InteractiveRpcService {
    data_home: PathBuf,
    host_epoch: String,
    inner: Mutex<ServiceInner>,
}

impl InteractiveRpcService {
    pub(crate) fn new(data_home: PathBuf) -> Self {
        Self {
            data_home,
            host_epoch: uuid::Uuid::new_v4().to_string(),
            inner: Mutex::new(ServiceInner {
                disposed: false,
                views: HashMap::new(),
                retired: HashMap::new(),
                open_requests: HashMap::new(),
                layout_owners: HashMap::new(),
                touched_workspaces: HashSet::new(),
            }),
        }
    }

    pub(crate) fn handles(method: &str) -> bool {
        matches!(
            method,
            "interactive_results.open"
                | "interactive_results.cancel_open"
                | "interactive_results.acquire"
                | "interactive_results.release"
                | peer_contract::registry::INTERACTIVE_RESULTS_READ_STATE
                | "interactive_results.read_versions"
                | "interactive_results.open_version"
                | "interactive_results.prepare_draft"
                | "interactive_results.save"
                | "interactive_results.prepare_followup"
                | "resource_presentation.read_layout"
                | "resource_presentation.write_layout"
                | "interactive_results.prepare_resource"
                | "interactive_results.window_history_list"
                | "interactive_results.window_history_find"
                | "interactive_results.window_history_save"
                | "interactive_results.window_history_remove"
                | "interactive_results.release_sender"
                | "interactive_results.validate_draft"
        )
    }

    fn db_path(&self, workspace_id: &str) -> Result<PathBuf, &'static str> {
        if !interactive_token(workspace_id) {
            return Err("interactive_storage_unavailable");
        }
        Ok(self
            .data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("interactive-results")
            .join("store.sqlite"))
    }

    fn open_existing_db(&self, workspace_id: &str) -> Result<Option<Connection>, &'static str> {
        let path = self.db_path(workspace_id)?;
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open(&path).map_err(|_| "interactive_storage_unavailable")?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")
            .map_err(|_| "interactive_storage_incompatible")?;
        let ver: u32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|_| "interactive_storage_incompatible")?;
        if ver != 5 {
            return Err("interactive_storage_incompatible");
        }
        Ok(Some(conn))
    }

    fn open_db_rw(&self, workspace_id: &str) -> Result<Connection, &'static str> {
        let path = self.db_path(workspace_id)?;
        if !path.is_file() {
            return Err("interactive_result_unavailable");
        }
        let conn = Connection::open(&path).map_err(|_| "interactive_storage_unavailable")?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000; \
             PRAGMA journal_mode = WAL; \
             PRAGMA synchronous = FULL;",
        )
        .map_err(|_| "interactive_storage_incompatible")?;
        let ver: u32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|_| "interactive_storage_incompatible")?;
        if ver != 5 {
            return Err("interactive_storage_incompatible");
        }
        Ok(conn)
    }

    fn release_writer_in_db(
        &self,
        reference: &InteractiveResultReference,
        handle: &ViewHandle,
        writer: &WriterToken,
    ) {
        let Ok(conn) = self.open_db_rw(&reference.owner.workspace_id) else {
            return;
        };
        let _ = conn.execute_batch("BEGIN IMMEDIATE");
        let row: Option<Option<String>> = conn
            .query_row(
                "SELECT writer FROM states WHERE id=?1 AND version=?2",
                params![&reference.result_id, &reference.content_version],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if let Some(Some(raw_writer)) = row
            && let Ok(actual) = serde_json::from_str::<Value>(&raw_writer)
            && self.writer_matches(&actual, writer, handle)
        {
            let _ = conn.execute(
                "UPDATE states SET writer=NULL WHERE id=?1 AND version=?2",
                params![&reference.result_id, &reference.content_version],
            );
        }
        let _ = conn.execute_batch("COMMIT");
    }

    fn writer_matches(&self, actual: &Value, supplied: &WriterToken, handle: &ViewHandle) -> bool {
        actual.get("hostEpoch").and_then(Value::as_str) == Some(self.host_epoch.as_str())
            && actual.get("pid").and_then(Value::as_u64) == Some(u64::from(std::process::id()))
            && actual.get("token").and_then(Value::as_str) == Some(supplied.token.as_str())
            && actual.get("viewId").and_then(Value::as_str) == Some(handle.view_id.as_str())
            && actual.get("windowId").and_then(Value::as_str) == Some(handle.window_id.as_str())
            && actual.get("viewGeneration").and_then(Value::as_str)
                == Some(handle.generation.as_str())
            && actual.get("generation").and_then(Value::as_str)
                == Some(supplied.generation.as_str())
            && supplied.view_id == handle.view_id
    }

    fn retire_view_locked(&self, inner: &mut ServiceInner, view_id: &str) {
        let Some(rec) = inner.views.remove(view_id) else {
            return;
        };
        if let Some(ref w) = rec.writer {
            self.release_writer_in_db(&rec.reference, &rec.handle, w);
        }
        inner
            .open_requests
            .remove(&(rec.sender.clone(), rec.request_id.clone()));
        inner.retired.insert(
            rec.handle.view_id.clone(),
            RetiredViewRecord {
                sender: rec.sender,
                handle: rec.handle,
                writer: rec.writer,
            },
        );
        if inner.retired.len() > MAX_VIEWS * 2
            && let Some(first) = inner.retired.keys().next().cloned()
        {
            inner.retired.remove(&first);
        }
    }

    pub(crate) fn remove_client(&self, client_id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = inner
            .views
            .iter()
            .filter(|(_, v)| v.sender.client_id == client_id)
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            self.retire_view_locked(&mut inner, &id);
        }
        inner
            .layout_owners
            .retain(|sender, _| sender.client_id != client_id);
    }

    pub(crate) fn remove_sender(&self, client_id: u64, sender_id: &str) {
        let key = SenderKey {
            client_id,
            sender_id: sender_id.to_owned(),
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = inner
            .views
            .iter()
            .filter(|(_, v)| v.sender == key)
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            self.retire_view_locked(&mut inner, &id);
        }
        inner.layout_owners.remove(&key);
    }

    pub(crate) fn shutdown(&self) {
        let touched: Vec<String> = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.disposed = true;
            let ids: Vec<String> = inner.views.keys().cloned().collect();
            for id in ids {
                self.retire_view_locked(&mut inner, &id);
            }
            inner.open_requests.clear();
            inner.retired.clear();
            inner.layout_owners.clear();
            inner.touched_workspaces.drain().collect()
        };
        for ws in touched {
            if let Ok(conn) = self.open_db_rw(&ws) {
                let _ = conn.execute_batch("BEGIN IMMEDIATE");
                let mut to_clear = Vec::new();
                if let Ok(mut stmt) =
                    conn.prepare("SELECT id, version, writer FROM states WHERE writer IS NOT NULL")
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                {
                    for row in rows.flatten() {
                        if serde_json::from_str::<Value>(&row.2)
                            .ok()
                            .and_then(|v| {
                                v.get("hostEpoch")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .as_deref()
                            == Some(self.host_epoch.as_str())
                        {
                            to_clear.push((row.0, row.1));
                        }
                    }
                }
                for (id, ver) in to_clear {
                    let _ = conn.execute(
                        "UPDATE states SET writer=NULL WHERE id=?1 AND version=?2",
                        params![id, ver],
                    );
                }
                let _ = conn.execute_batch("COMMIT");
            }
        }
    }

    fn locate_view(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        raw_handle: &Value,
    ) -> Result<InteractiveViewRecord, &'static str> {
        let handle = normalize_view_handle(raw_handle).ok_or("interactive_view_stale")?;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disposed {
            return Err("interactive_view_stale");
        }
        let rec = inner
            .views
            .get_mut(&handle.view_id)
            .ok_or("interactive_view_stale")?;
        if rec.sender != caller.sender || rec.role != caller.role || rec.handle != handle {
            return Err("interactive_view_stale");
        }
        if rec.role == "resource"
            && let Some(ref nr) = caller.native_reference
            && *nr != rec.reference
        {
            return Err("interactive_view_stale");
        }
        if !rec.owner_replaced && has_owner_replacement(ctx, &rec.reference.owner) {
            rec.owner_replaced = true;
        }
        if rec.owner_replaced {
            return Err("interactive_owner_replaced");
        }
        if current_owner_of(ctx, &rec.reference.owner.workspace_id).as_ref()
            != Some(&rec.reference.owner)
        {
            return Err("interactive_view_stale");
        }
        Ok(rec.clone())
    }

    fn default_state_snapshot(
        reference: &InteractiveResultReference,
        published: &Value,
    ) -> Result<Value, &'static str> {
        let content = published
            .get("content")
            .ok_or("interactive_storage_corrupt")?;
        let initial_values = content
            .get("initialValues")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let input_drafts = json!({});
        let state_digest = digest_json(&json!({
            "values": initial_values,
            "inputDrafts": input_drafts,
        }))?;
        Ok(json!({
            "result": serde_json::to_value(reference).map_err(|_| "interactive_storage_corrupt")?,
            "specHash": content["specHash"],
            "stateSchemaHash": content["stateSchemaHash"],
            "stateRevision": 0,
            "values": initial_values,
            "inputDrafts": input_drafts,
            "stateDigest": state_digest,
            "updatedAt": published["createdAt"],
            "requestId": "initial",
        }))
    }

    fn check_stored_snapshot(
        snapshot: &Value,
        reference: &InteractiveResultReference,
        published: &Value,
    ) -> Result<(), &'static str> {
        let obj = snapshot.as_object().ok_or("interactive_state_corrupt")?;
        let ref_val = serde_json::to_value(reference).map_err(|_| "interactive_state_corrupt")?;
        let content = published
            .get("content")
            .ok_or("interactive_storage_corrupt")?;
        if !canonical_eq(obj.get("result").unwrap_or(&Value::Null), &ref_val)
            || obj.get("specHash") != content.get("specHash")
            || obj.get("stateSchemaHash") != content.get("stateSchemaHash")
            || obj.get("stateRevision").and_then(Value::as_u64).is_none()
            || !obj
                .get("requestId")
                .and_then(Value::as_str)
                .is_some_and(interactive_token)
        {
            return Err("interactive_state_corrupt");
        }
        let values = obj.get("values").ok_or("interactive_state_corrupt")?;
        let input_drafts = obj.get("inputDrafts").ok_or("interactive_state_corrupt")?;
        let expected_digest = digest_json(&json!({
            "values": values,
            "inputDrafts": input_drafts,
        }))?;
        if obj.get("stateDigest").and_then(Value::as_str) != Some(expected_digest.as_str()) {
            return Err("interactive_state_corrupt");
        }
        validate_state(values, &content["stateSchema"], input_drafts)
            .map_err(|_| "interactive_state_corrupt")?;
        Ok(())
    }

    fn load_state_row(
        conn: Option<&Connection>,
        reference: &InteractiveResultReference,
        published: &Value,
    ) -> Result<(Value, Option<Value>), &'static str> {
        let row: Option<(String, Option<String>)> = match conn {
            Some(c) => c
                .query_row(
                    "SELECT snapshot, writer FROM states WHERE id=?1 AND version=?2",
                    params![&reference.result_id, &reference.content_version],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|_| "interactive_storage_corrupt")?,
            None => None,
        };
        let Some((snap_raw, writer_raw)) = row else {
            return Ok((Self::default_state_snapshot(reference, published)?, None));
        };
        let snapshot: Value =
            serde_json::from_str(&snap_raw).map_err(|_| "interactive_state_corrupt")?;
        Self::check_stored_snapshot(&snapshot, reference, published)?;
        let writer = match writer_raw {
            Some(w) => {
                Some(serde_json::from_str::<Value>(&w).map_err(|_| "interactive_state_corrupt")?)
            }
            None => None,
        };
        Ok((snapshot, writer))
    }

    fn read_published_version(
        &self,
        ctx: &ServerContext,
        reference: &InteractiveResultReference,
    ) -> Result<Value, &'static str> {
        ctx.project_host
            .host()
            .interactive_results()
            .get_version(reference, false)
            .map_err(|e| match e.code {
                "interactive_result_unavailable" => "interactive_result_unavailable",
                "interactive_scope_denied" => "interactive_scope_denied",
                "interactive_content_cleaned" => "interactive_content_cleaned",
                "interactive_storage_incompatible" => "interactive_storage_incompatible",
                "interactive_storage_corrupt" => "interactive_storage_corrupt",
                "publication_index_pending" => "publication_index_pending",
                "publication_unknown" => "publication_unknown",
                _ => "interactive_storage_unavailable",
            })
    }

    fn read_versions_for_ref(
        &self,
        ctx: &ServerContext,
        reference: &InteractiveResultReference,
    ) -> Result<Value, &'static str> {
        let published = self.read_published_version(ctx, reference)?;
        let conn = self
            .open_existing_db(&reference.owner.workspace_id)?
            .ok_or("interactive_result_unavailable")?;
        let owner_enc = encode_json(
            &serde_json::to_value(&reference.owner).map_err(|_| "interactive_storage_corrupt")?,
        )?;
        let head_row: Option<(String, String)> = conn
            .query_row(
                "SELECT owner, head FROM results WHERE id=?1",
                params![&reference.result_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| "interactive_storage_corrupt")?;
        let Some((row_owner, head_ver)) = head_row else {
            return Err("interactive_result_unavailable");
        };
        if row_owner != owner_enc || !interactive_digest(&head_ver) {
            return Err("interactive_storage_corrupt");
        }
        let head_ref = InteractiveResultReference {
            owner: reference.owner.clone(),
            result_id: reference.result_id.clone(),
            content_version: head_ver,
        };
        let _ = self.read_published_version(ctx, &head_ref)?;

        let mut out = json!({
            "reference": serde_json::to_value(reference).map_err(|_| "interactive_storage_corrupt")?,
            "head": serde_json::to_value(&head_ref).map_err(|_| "interactive_storage_corrupt")?,
        });
        if let Some(pred_val) = published.get("predecessor").filter(|v| !v.is_null()) {
            let pred = normalize_reference(pred_val).ok_or("interactive_storage_corrupt")?;
            if pred.owner != reference.owner
                || pred.result_id != reference.result_id
                || pred == *reference
            {
                return Err("interactive_storage_corrupt");
            }
            let _ = self.read_published_version(ctx, &pred)?;
            out["predecessor"] =
                serde_json::to_value(&pred).map_err(|_| "interactive_storage_corrupt")?;
        }
        Ok(out)
    }

    fn read_cleaned_summary(
        &self,
        reference: &InteractiveResultReference,
    ) -> Result<Value, &'static str> {
        let Some(conn) = self.open_existing_db(&reference.owner.workspace_id)? else {
            return Err("interactive_result_unavailable");
        };
        let owner_val =
            serde_json::to_value(&reference.owner).map_err(|_| "interactive_storage_corrupt")?;
        let owner_enc = encode_json(&owner_val)?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT body FROM presentation WHERE category='interactive-cleanup' AND id=?1 AND owner=?2",
                params![&reference.result_id, &owner_enc],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| "interactive_cleanup_corrupt")?;
        let Some(raw) = raw else {
            return Err("interactive_cleanup_corrupt");
        };
        let receipt: Value =
            serde_json::from_str(&raw).map_err(|_| "interactive_cleanup_corrupt")?;
        let versions = receipt
            .get("versions")
            .and_then(Value::as_array)
            .ok_or("interactive_cleanup_corrupt")?;
        let ref_val = serde_json::to_value(reference).map_err(|_| "interactive_cleanup_corrupt")?;
        let entry = versions
            .iter()
            .find(|v| canonical_eq(&v["reference"], &ref_val))
            .ok_or("interactive_cleanup_corrupt")?;
        Ok(json!({
            "schemaVersion": 1,
            "availability": "cleaned",
            "summaryKind": "saved-model-summary",
            "ref": reference.locator(),
            "reference": ref_val,
            "source": entry["source"],
            "dataLevel": entry["dataLevel"],
            "title": entry["title"],
            "textFallback": entry["textFallback"],
            "truncated": entry["truncated"],
            "cleanedAt": receipt["cleanedAt"],
        }))
    }

    fn read_text_summary(
        &self,
        ctx: &ServerContext,
        reference: &InteractiveResultReference,
    ) -> Result<Value, &'static str> {
        match self.read_published_version(ctx, reference) {
            Ok(fixed) => {
                let content = fixed.get("content").ok_or("interactive_storage_corrupt")?;
                let title = content
                    .get("title")
                    .and_then(Value::as_str)
                    .ok_or("interactive_publication_unavailable")?;
                let full_fallback = content
                    .get("textFallback")
                    .and_then(Value::as_str)
                    .ok_or("interactive_publication_unavailable")?;
                let text_fallback: String = full_fallback.chars().take(8192).collect();
                let truncated = text_fallback.len() < full_fallback.len();
                Ok(json!({
                    "schemaVersion": 1,
                    "availability": "available",
                    "summaryKind": "saved-model-summary",
                    "ref": reference.locator(),
                    "reference": serde_json::to_value(reference).map_err(|_| "interactive_storage_corrupt")?,
                    "source": fixed["source"],
                    "dataLevel": fixed["dataLevel"],
                    "contentSchemaVersion": content["schemaVersion"],
                    "libraryVersion": content["libraryVersion"],
                    "title": title,
                    "textFallback": text_fallback,
                    "truncated": truncated,
                }))
            }
            Err("interactive_content_cleaned") => self.read_cleaned_summary(reference),
            Err(code) => Err(code),
        }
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
        if method == "interactive_results.release_sender" {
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

        let svc = Arc::clone(self);
        let ctx_clone = Arc::clone(ctx);
        let method_owned = method.to_owned();
        tokio::task::spawn_blocking(move || {
            svc.handle_blocking(&ctx_clone, &caller, &method_owned, req)
        })
        .await
        .map_err(|_| RpcError::internal_error("interactive_rpc worker failed"))
    }

    fn handle_blocking(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        method: &str,
        req: Value,
    ) -> Value {
        match method {
            "interactive_results.open" => self.handle_open(ctx, caller, req),
            "interactive_results.cancel_open" => self.handle_cancel_open(caller, req),
            peer_contract::registry::INTERACTIVE_RESULTS_READ_STATE => {
                self.handle_read_state(ctx, caller, req)
            }
            "interactive_results.read_versions" => self.handle_read_versions(ctx, caller, req),
            "interactive_results.open_version" => self.handle_open_version(ctx, caller, req),
            "interactive_results.acquire" => self.handle_acquire(ctx, caller, req),
            "interactive_results.save" => self.handle_save(ctx, caller, req),
            "interactive_results.release" => self.handle_release(caller, req),
            "interactive_results.prepare_followup" => {
                self.handle_prepare_followup(ctx, caller, req)
            }
            "interactive_results.prepare_draft" => self.handle_prepare_draft(ctx, caller, req),
            "resource_presentation.read_layout" => self.handle_read_layout(ctx, caller, req),
            "resource_presentation.write_layout" => self.handle_write_layout(ctx, caller, req),
            "interactive_results.prepare_resource" => self.handle_prepare_resource(ctx, req),
            "interactive_results.window_history_list" => self.handle_window_history_list(ctx, req),
            "interactive_results.window_history_find" => self.handle_window_history_find(ctx, req),
            "interactive_results.window_history_save" => self.handle_window_history_save(ctx, req),
            "interactive_results.window_history_remove" => {
                self.handle_window_history_remove(ctx, req)
            }
            "interactive_results.validate_draft" => {
                let draft = req.get("draft").unwrap_or(&req);
                let bindings = req.get("bindings").unwrap_or(&Value::Null);
                match validate_draft_sync(draft, bindings) {
                    Ok(content) => json!({ "ok": true, "result": content }),
                    Err(e) => json!({
                        "ok": false,
                        "code": e.code,
                        "path": e.path,
                        "details": e.details,
                    }),
                }
            }
            _ => fail("interactive_request_invalid"),
        }
    }

    fn handle_open(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !matches!(caller.role.as_str(), "main" | "resource")
            || !check_allowed_keys(&req, &["reference", "requestId"])
        {
            return fail("interactive_request_invalid");
        }
        let Some(reference) = req.get("reference").and_then(normalize_reference) else {
            return fail("interactive_request_invalid");
        };
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
            .map(str::to_owned)
        else {
            return fail("interactive_request_invalid");
        };

        // Check idempotent open by same sender + requestId.
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed {
                return fail("interactive_authority_unavailable");
            }
            if let Some((prev_ref, prev_handle)) = inner
                .open_requests
                .get(&(caller.sender.clone(), request_id.clone()))
            {
                if *prev_ref != reference {
                    return fail("interactive_open_parameter_conflict");
                }
                let handle_json = prev_handle.to_json();
                drop(inner);
                return match self.locate_view(ctx, caller, &handle_json) {
                    Ok(rec) => self.build_open_reply(ctx, &rec),
                    Err(code) => fail(code),
                };
            }
            if inner.views.len() >= MAX_VIEWS {
                return fail("interactive_view_limit");
            }
        }

        // Verify current owner and native window binding.
        if current_owner_of(ctx, &reference.owner.workspace_id).as_ref() != Some(&reference.owner) {
            return fail("interactive_scope_denied");
        }
        if caller.role == "resource"
            && let Some(ref nr) = caller.native_reference
            && *nr != reference
        {
            return fail("interactive_scope_denied");
        }

        let handle = ViewHandle {
            view_id: uuid::Uuid::new_v4().to_string(),
            window_id: uuid::Uuid::new_v4().to_string(),
            generation: uuid::Uuid::new_v4().to_string(),
        };
        let rec = InteractiveViewRecord {
            sender: caller.sender.clone(),
            role: caller.role.clone(),
            reference: reference.clone(),
            handle: handle.clone(),
            request_id: request_id.clone(),
            writer: None,
            owner_replaced: false,
        };
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if caller.role == "main"
                && let Ok(owner_key) =
                    encode_json(&serde_json::to_value(&reference.owner).unwrap_or(Value::Null))
            {
                let set = inner
                    .layout_owners
                    .entry(caller.sender.clone())
                    .or_default();
                if set.len() < 256 {
                    set.insert(owner_key);
                }
            }
            inner.views.insert(handle.view_id.clone(), rec.clone());
            inner.open_requests.insert(
                (caller.sender.clone(), request_id),
                (reference, handle.clone()),
            );
        }

        let reply = self.build_open_reply(ctx, &rec);
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.retire_view_locked(&mut inner, &handle.view_id);
        }
        reply
    }

    fn build_open_reply(&self, ctx: &ServerContext, rec: &InteractiveViewRecord) -> Value {
        let fixed = match self.read_published_version(ctx, &rec.reference) {
            Ok(v) => v,
            Err("interactive_content_cleaned") => {
                if let Ok(summary) = self.read_text_summary(ctx, &rec.reference) {
                    return json!({
                        "ok": false,
                        "code": "interactive_content_cleaned",
                        "summary": {
                            "reference": summary["reference"],
                            "title": summary["title"],
                            "textFallback": summary["textFallback"],
                            "dataLevel": summary["dataLevel"],
                            "availability": "cleaned",
                            "cleanedAt": summary["cleanedAt"],
                            "truncated": summary["truncated"],
                        },
                    });
                }
                return fail("interactive_content_cleaned");
            }
            Err(code) => return fail(code),
        };
        let conn = match self.open_existing_db(&rec.reference.owner.workspace_id) {
            Ok(c) => c,
            Err(code) => return fail(code),
        };
        let state = match Self::load_state_row(conn.as_ref(), &rec.reference, &fixed) {
            Ok((snap, _)) => snap,
            Err(code) => {
                let content = &fixed["content"];
                return json!({
                    "ok": false,
                    "code": code,
                    "summary": {
                        "reference": fixed["reference"],
                        "title": content["title"],
                        "textFallback": content["textFallback"],
                        "specHash": content["specHash"],
                        "libraryVersion": content["libraryVersion"],
                        "dataLevel": fixed["dataLevel"],
                    },
                });
            }
        };

        let mut result = json!({
            "reference": fixed["reference"],
            "content": fixed["content"],
            "source": fixed["source"],
            "provenance": fixed["provenance"],
            "evidenceRef": fixed["evidenceRef"],
            "artifactRef": fixed["artifactRef"],
            "dataLevel": fixed["dataLevel"],
            "createdAt": fixed["createdAt"],
        });
        if let Some(pred) = fixed.get("predecessor").filter(|v| !v.is_null()) {
            result["predecessor"] = pred.clone();
        }
        json!({
            "ok": true,
            "handle": rec.handle.to_json(),
            "result": result,
            "state": state,
        })
    }

    fn handle_cancel_open(&self, caller: &CallerMeta, req: Value) -> Value {
        if !matches!(caller.role.as_str(), "main" | "resource")
            || !check_allowed_keys(&req, &["requestId"])
        {
            return fail("interactive_request_invalid");
        }
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
        else {
            return fail("interactive_request_invalid");
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = inner
            .views
            .iter()
            .filter(|(_, v)| v.sender == caller.sender && v.request_id == request_id)
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            self.retire_view_locked(&mut inner, &id);
        }
        json!({ "ok": true })
    }

    fn handle_read_state(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle"]) {
            return fail("interactive_request_invalid");
        }
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let fixed = match self.read_published_version(ctx, &rec.reference) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let conn = match self.open_existing_db(&rec.reference.owner.workspace_id) {
            Ok(c) => c,
            Err(code) => return fail(code),
        };
        match Self::load_state_row(conn.as_ref(), &rec.reference, &fixed) {
            Ok((state, _)) => json!({ "ok": true, "state": state }),
            Err(code) => fail(code),
        }
    }

    fn handle_read_versions(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle"]) {
            return fail("interactive_request_invalid");
        }
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        match self.read_versions_for_ref(ctx, &rec.reference) {
            Ok(versions) => json!({ "ok": true, "versions": versions }),
            Err(code) => fail(code),
        }
    }

    fn handle_open_version(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "relation", "expectedReference"]) {
            return fail("interactive_request_invalid");
        }
        let Some(relation) = req
            .get("relation")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "head" | "predecessor"))
        else {
            return fail("interactive_request_invalid");
        };
        let Some(expected) = req.get("expectedReference").and_then(normalize_reference) else {
            return fail("interactive_request_invalid");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let versions = match self.read_versions_for_ref(ctx, &rec.reference) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let Some(target) = versions.get(relation).and_then(normalize_reference) else {
            return fail("version_conflict");
        };
        if target != expected {
            return fail("version_conflict");
        }
        if target == rec.reference {
            return fail("interactive_version_unchanged");
        }
        json!({
            "ok": true,
            "reference": serde_json::to_value(&target).unwrap_or(Value::Null),
        })
    }

    fn handle_acquire(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "expectedRevision", "takeover"]) {
            return fail("interactive_request_invalid");
        }
        let Some(expected_rev) = req.get("expectedRevision").and_then(Value::as_u64) else {
            return fail("interactive_request_invalid");
        };
        let takeover = match req.get("takeover") {
            None => false,
            Some(v) => match v.as_bool() {
                Some(b) => b,
                None => return fail("interactive_request_invalid"),
            },
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let fixed = match self.read_published_version(ctx, &rec.reference) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let conn = match self.open_db_rw(&rec.reference.owner.workspace_id) {
            Ok(c) => c,
            Err(code) => return fail(code),
        };
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return fail("interactive_storage_unavailable");
        }
        let res: Result<WriterToken, &'static str> = (|| {
            let (snapshot, old_writer) = Self::load_state_row(Some(&conn), &rec.reference, &fixed)?;
            if snapshot.get("stateRevision").and_then(Value::as_u64) != Some(expected_rev) {
                return Err("interactive_state_conflict");
            }
            if let Some(ref old) = old_writer {
                if old.get("hostEpoch").and_then(Value::as_str) == Some(self.host_epoch.as_str())
                    && old.get("viewId").and_then(Value::as_str)
                        == Some(rec.handle.view_id.as_str())
                    && old.get("windowId").and_then(Value::as_str)
                        == Some(rec.handle.window_id.as_str())
                    && old.get("viewGeneration").and_then(Value::as_str)
                        == Some(rec.handle.generation.as_str())
                {
                    let generation = old
                        .get("generation")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let token = old
                        .get("token")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    return Ok(WriterToken {
                        view_id: rec.handle.view_id.clone(),
                        generation,
                        token,
                    });
                }
                let old_pid = old.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
                if is_pid_alive(old_pid) && !takeover {
                    return Err("interactive_writer_busy");
                }
            }
            let generation = uuid::Uuid::new_v4().to_string();
            let token = uuid::Uuid::new_v4().to_string();
            let stored_writer = json!({
                "viewId": rec.handle.view_id,
                "windowId": rec.handle.window_id,
                "viewGeneration": rec.handle.generation,
                "generation": generation,
                "token": token,
                "hostEpoch": self.host_epoch,
                "pid": std::process::id(),
            });
            let snap_enc = encode_json(&snapshot)?;
            let writer_enc = encode_json(&stored_writer)?;
            conn.execute(
                "INSERT INTO states VALUES(?1, ?2, ?3, ?4) \
                 ON CONFLICT(id, version) DO UPDATE SET snapshot=excluded.snapshot, writer=excluded.writer",
                params![
                    &rec.reference.result_id,
                    &rec.reference.content_version,
                    &snap_enc,
                    &writer_enc
                ],
            )
            .map_err(|_| "interactive_storage_unavailable")?;
            Ok(WriterToken {
                view_id: rec.handle.view_id.clone(),
                generation,
                token,
            })
        })();
        match res {
            Ok(writer) => {
                if conn.execute_batch("COMMIT").is_err() {
                    let _ = conn.execute_batch("ROLLBACK");
                    return fail("interactive_storage_unavailable");
                }
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner
                        .touched_workspaces
                        .insert(rec.reference.owner.workspace_id.clone());
                    if let Some(v) = inner.views.get_mut(&rec.handle.view_id) {
                        v.writer = Some(writer.clone());
                    }
                }
                json!({ "ok": true, "writer": writer.to_json() })
            }
            Err(code) => {
                let _ = conn.execute_batch("ROLLBACK");
                fail(code)
            }
        }
    }

    fn handle_save(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(
            &req,
            &[
                "handle",
                "writer",
                "expectedRevision",
                "requestId",
                "values",
                "inputDrafts",
            ],
        ) {
            return fail("interactive_request_invalid");
        }
        let Some(writer) = req.get("writer").and_then(normalize_writer) else {
            return json!({ "ok": false, "code": "interactive_writer_stale", "saveStatus": "not_committed" });
        };
        let Some(expected_rev) = req.get("expectedRevision").and_then(Value::as_u64) else {
            return fail("interactive_save_invalid");
        };
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
        else {
            return fail("interactive_save_invalid");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err("interactive_owner_replaced") => {
                // Report exact committed/not_committed settlement status for an already-dispatched
                // request so the UI can safely discard only unconfirmed later edits.
                if let Some(handle) = req.get("handle").and_then(normalize_view_handle) {
                    let replaced_rec = {
                        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner
                            .views
                            .get(&handle.view_id)
                            .filter(|v| v.sender == caller.sender && v.handle == handle)
                            .cloned()
                    };
                    if let Some(r) = replaced_rec
                        && writer.view_id == r.handle.view_id
                        && let Ok(fixed) = self.read_published_version(ctx, &r.reference)
                        && let Ok((norm_values, norm_drafts)) = validate_state(
                            req.get("values").unwrap_or(&Value::Null),
                            &fixed["content"]["stateSchema"],
                            req.get("inputDrafts").unwrap_or(&Value::Null),
                        )
                        && let Ok(args_digest) = digest_json(&json!({
                            "identity": r.handle.to_json(),
                            "writer": writer.to_json(),
                            "expectedRevision": expected_rev,
                            "values": norm_values,
                            "inputDrafts": norm_drafts,
                        }))
                        && let Ok(Some(conn)) =
                            self.open_existing_db(&r.reference.owner.workspace_id)
                        && let Ok(prior) = conn
                            .query_row(
                                "SELECT argsDigest FROM saves WHERE id=?1 AND version=?2 AND requestId=?3",
                                params![&r.reference.result_id, &r.reference.content_version, request_id],
                                |row| row.get::<_, String>(0),
                            )
                            .optional()
                    {
                        let save_status = match prior {
                            Some(prev_digest) if prev_digest == args_digest => "committed",
                            None => "not_committed",
                            Some(_) => {
                                return json!({
                                    "ok": false,
                                    "code": "interactive_owner_replaced",
                                });
                            }
                        };
                        return json!({
                            "ok": false,
                            "code": "interactive_owner_replaced",
                            "saveStatus": save_status,
                        });
                    }
                }
                return fail("interactive_owner_replaced");
            }
            Err(code) => return fail(code),
        };
        if writer.view_id != rec.handle.view_id {
            return json!({ "ok": false, "code": "interactive_writer_stale", "saveStatus": "not_committed" });
        }
        let fixed = match self.read_published_version(ctx, &rec.reference) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let values_in = req.get("values").unwrap_or(&Value::Null);
        let drafts_in = req.get("inputDrafts").unwrap_or(&Value::Null);
        let (norm_values, norm_drafts) =
            match validate_state(values_in, &fixed["content"]["stateSchema"], drafts_in) {
                Ok(v) => v,
                Err(e) => return fail(&e.code),
            };
        let args_digest = match digest_json(&json!({
            "identity": rec.handle.to_json(),
            "writer": writer.to_json(),
            "expectedRevision": expected_rev,
            "values": norm_values,
            "inputDrafts": norm_drafts,
        })) {
            Ok(d) => d,
            Err(code) => return fail(code),
        };

        let conn = match self.open_db_rw(&rec.reference.owner.workspace_id) {
            Ok(c) => c,
            Err(code) => return fail(code),
        };
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return fail("interactive_storage_unavailable");
        }
        enum SaveOutcome {
            Ok {
                state: Value,
                writer_current: bool,
            },
            Err {
                code: &'static str,
                not_committed: bool,
            },
        }
        let outcome = (|| -> SaveOutcome {
            let (snapshot, actual_writer) =
                match Self::load_state_row(Some(&conn), &rec.reference, &fixed) {
                    Ok(v) => v,
                    Err(code) => {
                        return SaveOutcome::Err {
                            code,
                            not_committed: false,
                        };
                    }
                };
            // Check idempotent prior save receipt.
            let prior: Option<(String, String)> = match conn
                .query_row(
                    "SELECT argsDigest, receipt FROM saves WHERE id=?1 AND version=?2 AND requestId=?3",
                    params![&rec.reference.result_id, &rec.reference.content_version, request_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
            {
                Ok(p) => p,
                Err(_) => {
                    return SaveOutcome::Err {
                        code: "interactive_storage_unavailable",
                        not_committed: false,
                    };
                }
            };
            if let Some((prev_digest, prev_receipt_raw)) = prior {
                if prev_digest != args_digest {
                    return SaveOutcome::Err {
                        code: "interactive_save_parameter_conflict",
                        not_committed: false,
                    };
                }
                let Ok(receipt) = serde_json::from_str::<Value>(&prev_receipt_raw) else {
                    return SaveOutcome::Err {
                        code: "interactive_save_receipt_corrupt",
                        not_committed: false,
                    };
                };
                if Self::check_stored_snapshot(&receipt, &rec.reference, &fixed).is_err()
                    || receipt.get("requestId").and_then(Value::as_str) != Some(request_id)
                    || receipt.get("stateRevision").and_then(Value::as_u64)
                        != Some(expected_rev + 1)
                {
                    return SaveOutcome::Err {
                        code: "interactive_save_receipt_corrupt",
                        not_committed: false,
                    };
                }
                let writer_current = actual_writer
                    .as_ref()
                    .is_some_and(|w| self.writer_matches(w, &writer, &rec.handle));
                return SaveOutcome::Ok {
                    state: receipt,
                    writer_current,
                };
            }

            let writer_ok = actual_writer
                .as_ref()
                .is_some_and(|w| self.writer_matches(w, &writer, &rec.handle));
            if !writer_ok {
                return SaveOutcome::Err {
                    code: "interactive_writer_stale",
                    not_committed: true,
                };
            }
            let cur_rev = snapshot
                .get("stateRevision")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if cur_rev != expected_rev {
                return SaveOutcome::Err {
                    code: "interactive_state_conflict",
                    not_committed: cur_rev > expected_rev,
                };
            }

            let Ok(state_digest) = digest_json(&json!({
                "values": norm_values,
                "inputDrafts": norm_drafts,
            })) else {
                return SaveOutcome::Err {
                    code: "interactive_storage_corrupt",
                    not_committed: true,
                };
            };
            let mut next_snap = snapshot;
            next_snap["values"] = norm_values;
            next_snap["inputDrafts"] = norm_drafts;
            next_snap["stateRevision"] = json!(expected_rev + 1);
            next_snap["stateDigest"] = json!(state_digest);
            next_snap["updatedAt"] = json!(now_iso());
            next_snap["requestId"] = json!(request_id);

            let Ok(snap_enc) = encode_json(&next_snap) else {
                return SaveOutcome::Err {
                    code: "interactive_storage_corrupt",
                    not_committed: true,
                };
            };
            let writer_enc = actual_writer.as_ref().and_then(|w| encode_json(w).ok());
            if conn
                .execute(
                    "INSERT INTO states VALUES(?1, ?2, ?3, ?4) \
                     ON CONFLICT(id, version) DO UPDATE SET snapshot=excluded.snapshot, writer=excluded.writer",
                    params![
                        &rec.reference.result_id,
                        &rec.reference.content_version,
                        &snap_enc,
                        writer_enc
                    ],
                )
                .is_err()
                || conn
                    .execute(
                        "INSERT INTO saves VALUES(?1, ?2, ?3, ?4, ?5)",
                        params![
                            &rec.reference.result_id,
                            &rec.reference.content_version,
                            request_id,
                            &args_digest,
                            &snap_enc
                        ],
                    )
                    .is_err()
            {
                return SaveOutcome::Err {
                    code: "interactive_storage_unavailable",
                    not_committed: true,
                };
            }
            SaveOutcome::Ok {
                state: next_snap,
                writer_current: true,
            }
        })();

        match outcome {
            SaveOutcome::Ok {
                state,
                writer_current,
            } => {
                if conn.execute_batch("COMMIT").is_err() {
                    let _ = conn.execute_batch("ROLLBACK");
                    return fail("interactive_storage_unavailable");
                }
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner
                        .touched_workspaces
                        .insert(rec.reference.owner.workspace_id.clone());
                }
                json!({
                    "ok": true,
                    "state": state,
                    "writerCurrent": writer_current,
                })
            }
            SaveOutcome::Err {
                code,
                not_committed,
            } => {
                let _ = conn.execute_batch("ROLLBACK");
                if not_committed {
                    json!({ "ok": false, "code": code, "saveStatus": "not_committed" })
                } else {
                    fail(code)
                }
            }
        }
    }

    fn handle_release(&self, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["handle", "writer"]) {
            return fail("interactive_request_invalid");
        }
        let Some(handle) = req.get("handle").and_then(normalize_view_handle) else {
            return fail("interactive_view_stale");
        };
        let supplied_writer = match req.get("writer") {
            None => None,
            Some(v) if v.is_null() => None,
            Some(v) => match normalize_writer(v) {
                Some(w) => Some(w),
                None => return fail("interactive_writer_stale"),
            },
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disposed {
            return fail("interactive_view_stale");
        }
        if let Some(rec) = inner.views.get(&handle.view_id).cloned() {
            if rec.sender != caller.sender || rec.handle != handle {
                return fail("interactive_view_stale");
            }
            if let Some(ref sw) = supplied_writer
                && rec.writer.as_ref() != Some(sw)
            {
                return fail("interactive_writer_stale");
            }
            self.retire_view_locked(&mut inner, &handle.view_id);
            return json!({ "ok": true });
        }
        if let Some(ret) = inner.retired.get(&handle.view_id) {
            if ret.sender != caller.sender || ret.handle != handle {
                return fail("interactive_view_stale");
            }
            if let Some(ref sw) = supplied_writer
                && ret.writer.as_ref() != Some(sw)
            {
                return fail("interactive_writer_stale");
            }
            return json!({ "ok": true });
        }
        fail("interactive_view_stale")
    }

    fn handle_prepare_followup(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        req: Value,
    ) -> Value {
        if !check_allowed_keys(
            &req,
            &[
                "handle",
                "stateRevision",
                "stateDigest",
                "fields",
                "requestId",
            ],
        ) {
            return fail("interactive_request_invalid");
        }
        let Some(state_rev) = req.get("stateRevision").and_then(Value::as_u64) else {
            return fail("interactive_followup_invalid");
        };
        let Some(state_digest) = req
            .get("stateDigest")
            .and_then(Value::as_str)
            .filter(|s| interactive_digest(s))
        else {
            return fail("interactive_followup_invalid");
        };
        let Some(request_id) = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
        else {
            return fail("interactive_followup_invalid");
        };
        let Some(fields_arr) = req.get("fields").and_then(Value::as_array) else {
            return fail("interactive_followup_invalid");
        };
        if fields_arr.is_empty() || fields_arr.len() > 64 {
            return fail("interactive_followup_invalid");
        }
        let mut fields = Vec::with_capacity(fields_arr.len());
        let mut seen = HashSet::new();
        for f in fields_arr {
            let Some(s) = f.as_str() else {
                return fail("interactive_followup_invalid");
            };
            if !seen.insert(s) {
                return fail("interactive_followup_invalid");
            }
            fields.push(s.to_owned());
        }

        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let Some(ref writer) = rec.writer else {
            return fail("interactive_writer_required");
        };

        let mut sorted_fields = fields.clone();
        sorted_fields.sort();
        let ref_val = match serde_json::to_value(&rec.reference) {
            Ok(v) => v,
            Err(_) => return fail("interactive_storage_corrupt"),
        };
        let owner_enc = match encode_json(&ref_val["owner"]) {
            Ok(s) => s,
            Err(code) => return fail(code),
        };
        let args_digest = match digest_json(&json!({
            "reference": ref_val,
            "stateRevision": state_rev,
            "stateDigest": state_digest,
            "fields": sorted_fields,
        })) {
            Ok(d) => d,
            Err(code) => return fail(code),
        };

        let fixed = match self.read_published_version(ctx, &rec.reference) {
            Ok(v) => v,
            Err(code) => return fail(code),
        };
        let conn = match self.open_db_rw(&rec.reference.owner.workspace_id) {
            Ok(c) => c,
            Err(code) => return fail(code),
        };

        // Step 1: check writer, prior followup, state revision/digest, and incomplete drafts.
        let (snapshot, selected_values) = {
            let (snap, actual_writer) =
                match Self::load_state_row(Some(&conn), &rec.reference, &fixed) {
                    Ok(v) => v,
                    Err(code) => return fail(code),
                };
            if !actual_writer
                .as_ref()
                .is_some_and(|w| self.writer_matches(w, writer, &rec.handle))
            {
                return fail("interactive_writer_stale");
            }
            if let Ok(Some((prev_owner, prev_digest, prev_snap_raw))) = conn
                .query_row(
                    "SELECT owner, argsDigest, snapshot FROM followups WHERE id=?1",
                    params![request_id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
            {
                if prev_owner != owner_enc || prev_digest != args_digest {
                    return fail("interactive_followup_parameter_conflict");
                }
                return match serde_json::from_str::<Value>(&prev_snap_raw) {
                    Ok(v) if v.get("kind").and_then(Value::as_str) == Some(RETIRED_FOLLOWUP) => {
                        fail("interactive_followup_cleaned")
                    }
                    Ok(v) => json!({ "ok": true, "followup": v }),
                    Err(_) => fail("interactive_followup_corrupt"),
                };
            }
            if snap.get("stateRevision").and_then(Value::as_u64) != Some(state_rev)
                || snap.get("stateDigest").and_then(Value::as_str) != Some(state_digest)
            {
                return fail("state_revision_unavailable");
            }
            let Some(schema_map) = fixed["content"]["stateSchema"].as_object() else {
                return fail("interactive_followup_invalid");
            };
            let drafts_map = snap["inputDrafts"].as_object();
            let values_map = snap["values"].as_object();
            let mut selected = Map::new();
            for key in &fields {
                if !schema_map.contains_key(key) {
                    return fail("interactive_followup_invalid");
                }
                let val = values_map.and_then(|m| m.get(key)).unwrap_or(&Value::Null);
                if let Some(raw_draft) = drafts_map.and_then(|m| m.get(key)).and_then(Value::as_str)
                {
                    if let Some(num) = val.as_f64() {
                        if !is_numeric_draft(raw_draft)
                            || raw_draft.trim().parse::<f64>().ok() != Some(num)
                        {
                            return fail("followup_input_incomplete");
                        }
                    } else if val.as_str() != Some(raw_draft) {
                        return fail("followup_input_incomplete");
                    }
                }
                selected.insert(key.clone(), val.clone());
            }
            (snap, Value::Object(selected))
        };

        // Step 2: Pure Rust OpenUI `describe_state` (NO reverse callback to Electron!).
        let desc = match describe_state_sync(&fixed["content"], &snapshot["values"], &fields, false)
        {
            Ok(d) => d,
            Err(_) => return fail("interactive_condition_labels_unavailable"),
        };
        let desc_text = desc.get("text").and_then(Value::as_str).unwrap_or("");
        if desc.get("specHash") != fixed["content"].get("specHash")
            || desc.get("stateSchemaHash") != fixed["content"].get("stateSchemaHash")
        {
            return fail("interactive_condition_labels_unavailable");
        }
        let title = fixed["content"]["title"].as_str().unwrap_or("Interactive");
        let excerpt = format!("{title}\n{desc_text}");
        if excerpt.len() > 8192 {
            return fail("interactive_followup_limit");
        }

        let data_level = ctx
            .project_host
            .host()
            .interactive_results()
            .owner_data_level(
                &rec.reference.owner,
                fixed["dataLevel"].as_str().unwrap_or("D2_sensitive"),
            )
            .unwrap_or_else(|_| {
                fixed["dataLevel"]
                    .as_str()
                    .unwrap_or("D2_sensitive")
                    .to_owned()
            });

        // Step 3: Commit frozen followup snapshot in SQLite.
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return fail("interactive_storage_unavailable");
        }
        let body = json!({
            "followupId": request_id,
            "recipient": ref_val["owner"],
            "result": ref_val,
            "specHash": fixed["content"]["specHash"],
            "stateRevision": state_rev,
            "stateDigest": state_digest,
            "values": selected_values,
            "dataLevel": data_level,
            "capturedAt": now_iso(),
            "excerpt": excerpt,
        });
        let selection_digest = match digest_json(&body) {
            Ok(d) => d,
            Err(code) => {
                let _ = conn.execute_batch("ROLLBACK");
                return fail(code);
            }
        };
        let mut followup_snapshot = body;
        followup_snapshot["selectionDigest"] = json!(selection_digest);
        let snap_enc = match encode_json(&followup_snapshot) {
            Ok(s) => s,
            Err(code) => {
                let _ = conn.execute_batch("ROLLBACK");
                return fail(code);
            }
        };
        if snap_enc.len() > 32 * 1024 {
            let _ = conn.execute_batch("ROLLBACK");
            return fail("interactive_followup_limit");
        }
        if conn
            .execute(
                "INSERT INTO followups VALUES(?1, ?2, ?3, ?4)",
                params![request_id, &owner_enc, &args_digest, &snap_enc],
            )
            .is_err()
            || conn.execute_batch("COMMIT").is_err()
        {
            let _ = conn.execute_batch("ROLLBACK");
            return fail("interactive_storage_unavailable");
        }
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .touched_workspaces
                .insert(rec.reference.owner.workspace_id.clone());
        }
        json!({ "ok": true, "followup": followup_snapshot })
    }

    fn handle_prepare_draft(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !matches!(caller.role.as_str(), "main" | "resource")
            || !check_allowed_keys(&req, &["handle", "followupId"])
        {
            return fail("interactive_request_invalid");
        }
        let Some(followup_id) = req
            .get("followupId")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
        else {
            return fail("interactive_request_invalid");
        };
        let rec = match self.locate_view(ctx, caller, req.get("handle").unwrap_or(&Value::Null)) {
            Ok(r) => r,
            Err(code) => return fail(code),
        };
        let conn = match self.open_existing_db(&rec.reference.owner.workspace_id) {
            Ok(Some(c)) => c,
            Ok(None) => return fail("interactive_followup_unavailable"),
            Err(code) => return fail(code),
        };
        let ref_val = match serde_json::to_value(&rec.reference) {
            Ok(v) => v,
            Err(_) => return fail("interactive_storage_corrupt"),
        };
        let owner_enc = match encode_json(&ref_val["owner"]) {
            Ok(s) => s,
            Err(code) => return fail(code),
        };
        let row: Option<(String, String, String)> = match conn
            .query_row(
                "SELECT owner, argsDigest, snapshot FROM followups WHERE id=?1",
                params![followup_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
        {
            Ok(r) => r,
            Err(_) => return fail("interactive_storage_unavailable"),
        };
        let Some((row_owner, row_args_digest, snap_raw)) = row else {
            return fail("interactive_followup_unavailable");
        };
        if row_owner != owner_enc {
            return fail("interactive_followup_unavailable");
        }
        if !interactive_digest(&row_args_digest) {
            return fail("interactive_followup_corrupt");
        }
        let Ok(followup) = serde_json::from_str::<Value>(&snap_raw) else {
            return fail("interactive_followup_corrupt");
        };
        if followup.get("kind").and_then(Value::as_str) == Some(RETIRED_FOLLOWUP) {
            return fail("interactive_followup_cleaned");
        }
        if !canonical_eq(followup.get("result").unwrap_or(&Value::Null), &ref_val) {
            return fail("interactive_scope_denied");
        }
        // Build canonical ResourceFeedback attachment matching `interactiveFeedbackFromFollowup`.
        let feedback = json!({
            "id": followup["followupId"],
            "recipient": followup["recipient"],
            "capturedAt": followup["capturedAt"],
            "excerpt": followup["excerpt"],
            "resource": {
                "kind": "interactive",
                "reference": followup["result"],
            },
            "version": {
                "kind": "interactive",
                "followupId": followup["followupId"],
                "specHash": followup["specHash"],
                "stateRevision": followup["stateRevision"],
                "stateDigest": followup["stateDigest"],
                "selectionDigest": followup["selectionDigest"],
                "values": followup["values"],
                "dataLevel": followup["dataLevel"],
            },
            "selection": { "kind": "conditions" },
        });
        json!({
            "ok": true,
            "followupId": followup["followupId"],
            "identity": rec.handle.to_json(),
            "feedback": feedback,
        })
    }

    // -----------------------------------------------------------------------
    // ResourcePresentation Layout & Window History (in `presentation` table)
    // -----------------------------------------------------------------------

    fn check_layout_owner_scope(
        &self,
        ctx: &ServerContext,
        caller: &CallerMeta,
        owner: &InteractiveOwner,
    ) -> Result<String, &'static str> {
        if caller.role != "main" {
            return Err("interactive_scope_denied");
        }
        let owner_val = serde_json::to_value(owner).map_err(|_| "interactive_scope_denied")?;
        let owner_enc = encode_json(&owner_val)?;
        let current = current_owner_of(ctx, &owner.workspace_id);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disposed {
            return Err("interactive_scope_denied");
        }
        let seen = inner
            .layout_owners
            .entry(caller.sender.clone())
            .or_default();
        if current.as_ref() != Some(owner) {
            return Err(if current.is_some() && seen.contains(&owner_enc) {
                "interactive_owner_replaced"
            } else {
                "interactive_scope_denied"
            });
        }
        if !seen.contains(&owner_enc)
            && seen.len() >= 256
            && let Some(first) = seen.iter().next().cloned()
        {
            seen.remove(&first);
        }
        seen.insert(owner_enc.clone());
        Ok(owner_enc)
    }

    fn validate_layout_owner_refs(
        owner: &InteractiveOwner,
        layout: &Value,
    ) -> Result<(), &'static str> {
        if let Some(tabs) = layout
            .get("interactive")
            .and_then(|i| i.get("tabs"))
            .and_then(Value::as_array)
        {
            for tab in tabs {
                let Some(ref_obj) = tab.get("reference").and_then(normalize_reference) else {
                    return Err("interactive_layout_invalid");
                };
                if ref_obj.owner != *owner {
                    return Err("interactive_scope_denied");
                }
            }
        }
        if let Some(recent) = layout.get("recent").and_then(Value::as_array) {
            for item in recent {
                if let Some(raw_str) = item.as_str()
                    && let Ok(parsed) = serde_json::from_str::<Value>(raw_str)
                    && parsed.get("kind").and_then(Value::as_str) == Some("interactive")
                {
                    let Some(ref_obj) = parsed.get("reference").and_then(normalize_reference)
                    else {
                        return Err("interactive_layout_invalid");
                    };
                    if ref_obj.owner != *owner {
                        return Err("interactive_scope_denied");
                    }
                }
            }
        }
        Ok(())
    }

    fn normalize_layout_body(raw: &Value) -> Result<Value, &'static str> {
        let obj = raw.as_object().ok_or("interactive_layout_invalid")?;
        let order = obj
            .get("order")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= 256 && a.iter().all(Value::is_string))
            .ok_or("interactive_layout_invalid")?;
        let recent = obj
            .get("recent")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= 256 && a.iter().all(Value::is_string))
            .ok_or("interactive_layout_invalid")?;
        let interactive = obj
            .get("interactive")
            .and_then(Value::as_object)
            .ok_or("interactive_layout_invalid")?;
        let tabs = interactive
            .get("tabs")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= 64)
            .ok_or("interactive_layout_invalid")?;
        let active_tab_id = match interactive.get("activeTabId") {
            Some(Value::Null) | None => Value::Null,
            Some(Value::String(s)) if interactive_token(s) => Value::String(s.clone()),
            _ => return Err("interactive_layout_invalid"),
        };
        let mut seen_tab_ids = HashSet::new();
        for tab in tabs {
            let tobj = tab.as_object().ok_or("interactive_layout_invalid")?;
            let tid = tobj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| interactive_token(s))
                .ok_or("interactive_layout_invalid")?;
            if !seen_tab_ids.insert(tid) {
                return Err("interactive_layout_invalid");
            }
            if tobj
                .get("reference")
                .and_then(normalize_reference)
                .is_none()
            {
                return Err("interactive_layout_invalid");
            }
        }
        if let Some(active) = active_tab_id.as_str()
            && !seen_tab_ids.contains(active)
        {
            return Err("interactive_layout_invalid");
        }
        Ok(json!({
            "order": order,
            "recent": recent,
            "interactive": {
                "tabs": tabs,
                "activeTabId": active_tab_id,
            },
        }))
    }

    fn read_layout_row(
        conn: &Connection,
        owner: &InteractiveOwner,
        owner_enc: &str,
    ) -> Result<Option<Value>, &'static str> {
        let row: Option<String> = conn
            .query_row(
                "SELECT body FROM presentation WHERE category=?1 AND id=?2 AND owner=?3",
                params![CATEGORY_LAYOUT, "current", owner_enc],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| "interactive_presentation_corrupt")?;
        let Some(raw) = row else {
            return Ok(None);
        };
        let mut parsed: Value =
            serde_json::from_str(&raw).map_err(|_| "interactive_presentation_corrupt")?;
        if parsed.get("formatVersion").is_none() {
            parsed["formatVersion"] = json!(2);
            if parsed.get("interactive").is_none() {
                parsed["interactive"] = json!({ "tabs": [], "activeTabId": null });
            }
        }
        Self::validate_layout_owner_refs(owner, &parsed)
            .map_err(|_| "interactive_presentation_corrupt")?;
        Ok(Some(parsed))
    }

    fn handle_read_layout(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(&req, &["owner"]) {
            return fail("interactive_scope_denied");
        }
        let Some(owner) = req.get("owner").and_then(normalize_owner) else {
            return fail("interactive_scope_denied");
        };
        let owner_enc = match self.check_layout_owner_scope(ctx, caller, &owner) {
            Ok(e) => e,
            Err(code) => return fail(code),
        };
        let conn = match self.open_existing_db(&owner.workspace_id) {
            Ok(Some(c)) => c,
            Ok(None) => return json!({ "ok": true, "snapshot": null }),
            Err(code) => return fail(code),
        };
        match Self::read_layout_row(&conn, &owner, &owner_enc) {
            Ok(snapshot) => json!({ "ok": true, "snapshot": snapshot }),
            Err(code) => fail(code),
        }
    }

    fn handle_write_layout(&self, ctx: &ServerContext, caller: &CallerMeta, req: Value) -> Value {
        if !check_allowed_keys(
            &req,
            &[
                "owner",
                "expectedRevision",
                "order",
                "recent",
                "interactive",
            ],
        ) {
            return fail("interactive_scope_denied");
        }
        let Some(owner) = req.get("owner").and_then(normalize_owner) else {
            return fail("interactive_scope_denied");
        };
        let owner_enc = match self.check_layout_owner_scope(ctx, caller, &owner) {
            Ok(e) => e,
            Err(code) => return fail(code),
        };
        let Some(expected_rev) = req.get("expectedRevision").and_then(Value::as_u64) else {
            return fail("interactive_layout_invalid");
        };
        let layout = match Self::normalize_layout_body(&req) {
            Ok(l) => l,
            Err(code) => return fail(code),
        };
        if let Err(code) = Self::validate_layout_owner_refs(&owner, &layout) {
            return fail(code);
        }
        // Dormant feature must not create a private domain DB during ordinary navigation.
        let conn = match self.open_db_rw(&owner.workspace_id) {
            Ok(c) => c,
            Err(_) => return fail("interactive_presentation_unavailable"),
        };
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return fail("interactive_storage_unavailable");
        }
        let res: Result<Value, &'static str> = (|| {
            let published_meta: Option<String> = conn
                .query_row(
                    "SELECT v.metadata FROM versions v \
                     JOIN operations o ON o.id = json_extract(v.metadata, '$.operationId') \
                     WHERE v.owner=?1 AND v.availability IN ('available','cleaned') AND o.phase='published' \
                     ORDER BY v.availability LIMIT 1",
                    params![&owner_enc],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|_| "interactive_storage_corrupt")?;
            if published_meta.is_none() {
                return Err("interactive_presentation_unavailable");
            }
            let before = Self::read_layout_row(&conn, &owner, &owner_enc)?;
            let current_rev = before
                .as_ref()
                .and_then(|b| b.get("revision"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if current_rev != expected_rev {
                return Err("interactive_layout_conflict");
            }
            let next = json!({
                "formatVersion": 2,
                "order": layout["order"],
                "recent": layout["recent"],
                "interactive": layout["interactive"],
                "revision": expected_rev + 1,
                "updatedAt": now_iso(),
            });
            let encoded = encode_json(&next)?;
            conn.execute(
                "INSERT INTO presentation VALUES(?1, ?2, ?3, ?4) \
                 ON CONFLICT(category, id, owner) DO UPDATE SET body=excluded.body",
                params![CATEGORY_LAYOUT, "current", &owner_enc, &encoded],
            )
            .map_err(|_| "interactive_storage_unavailable")?;
            Ok(next)
        })();
        match res {
            Ok(snapshot) => {
                if conn.execute_batch("COMMIT").is_err() {
                    let _ = conn.execute_batch("ROLLBACK");
                    return fail("interactive_storage_unavailable");
                }
                json!({ "ok": true, "snapshot": snapshot })
            }
            Err(code) => {
                let _ = conn.execute_batch("ROLLBACK");
                fail(code)
            }
        }
    }

    // -----------------------------------------------------------------------
    // ResourceWindow Native Interactive Helpers (for thin Electron window shell)
    // -----------------------------------------------------------------------

    fn handle_prepare_resource(&self, ctx: &ServerContext, req: Value) -> Value {
        let resource = req.get("resource").unwrap_or(&req);
        if resource.get("kind").and_then(Value::as_str) != Some("interactive") {
            return json!({ "ok": false, "status": "scope_denied" });
        }
        let Some(reference) = resource.get("reference").and_then(normalize_reference) else {
            return json!({ "ok": false, "status": "scope_denied" });
        };
        if current_owner_of(ctx, &reference.owner.workspace_id).as_ref() != Some(&reference.owner) {
            return json!({ "ok": false, "status": "scope_denied" });
        }
        match self.read_text_summary(ctx, &reference) {
            Ok(summary) => json!({
                "ok": true,
                "owner": serde_json::to_value(&reference.owner).unwrap_or(Value::Null),
                "resource": {
                    "kind": "interactive",
                    "reference": serde_json::to_value(&reference).unwrap_or(Value::Null),
                },
                "title": summary["title"],
            }),
            Err(code) => {
                let status = match code {
                    "interactive_content_cleaned" => "content_cleaned",
                    "interactive_storage_incompatible" => "incompatible_result",
                    "interactive_result_unavailable" => "result_unavailable",
                    "interactive_scope_denied" => "scope_denied",
                    _ => "storage_unavailable",
                };
                json!({ "ok": false, "status": status })
            }
        }
    }

    fn load_window_history_rows_from_conn(
        conn: &Connection,
        owner_enc: &str,
    ) -> Result<Vec<Value>, &'static str> {
        let mut stmt = conn
            .prepare("SELECT id, body FROM presentation WHERE category=?1 AND owner=?2")
            .map_err(|_| "interactive_presentation_corrupt")?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![CATEGORY_HISTORY, owner_enc], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|_| "interactive_presentation_corrupt")?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "interactive_presentation_corrupt")?;
        if rows.len() > 8 {
            return Err("interactive_presentation_corrupt");
        }
        let mut entries = Vec::with_capacity(rows.len());
        for (id, body) in rows {
            let parsed: Value =
                serde_json::from_str(&body).map_err(|_| "interactive_presentation_corrupt")?;
            if parsed.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                return Err("interactive_presentation_corrupt");
            }
            entries.push(parsed);
        }
        entries.sort_by(|a, b| {
            let sa = a.get("savedAt").and_then(Value::as_str).unwrap_or("");
            let sb = b.get("savedAt").and_then(Value::as_str).unwrap_or("");
            sb.cmp(sa)
        });
        Ok(entries)
    }

    fn load_window_history_rows(
        &self,
        owner: &InteractiveOwner,
    ) -> Result<Vec<Value>, &'static str> {
        let owner_val = serde_json::to_value(owner).map_err(|_| "interactive_scope_denied")?;
        let owner_enc = encode_json(&owner_val)?;
        let Some(conn) = self.open_existing_db(&owner.workspace_id)? else {
            return Ok(Vec::new());
        };
        Self::load_window_history_rows_from_conn(&conn, &owner_enc)
    }

    fn handle_window_history_list(&self, ctx: &ServerContext, req: Value) -> Value {
        let Some(owner) = req
            .get("owner")
            .unwrap_or(&req)
            .as_object()
            .and_then(|_| normalize_owner(req.get("owner").unwrap_or(&req)))
        else {
            return json!({ "ok": false, "status": "scope_denied", "entries": [] });
        };
        if current_owner_of(ctx, &owner.workspace_id).as_ref() != Some(&owner) {
            return json!({ "ok": false, "status": "scope_denied", "entries": [] });
        }
        match self.load_window_history_rows(&owner) {
            Ok(rows) => {
                let entries: Vec<Value> = rows
                    .into_iter()
                    .map(|mut e| {
                        if let Some(obj) = e.as_object_mut() {
                            obj.remove("sourceBinding");
                        }
                        e
                    })
                    .collect();
                json!({ "ok": true, "status": "ok", "entries": entries })
            }
            Err(code) => {
                let status = if code == "interactive_scope_denied" {
                    "scope_denied"
                } else {
                    "storage_unavailable"
                };
                json!({ "ok": false, "status": status, "entries": [] })
            }
        }
    }

    fn handle_window_history_find(&self, ctx: &ServerContext, req: Value) -> Value {
        let Some(id) = req
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
        else {
            return json!({ "ok": true, "entry": null });
        };
        let Some(owner) = req.get("owner").and_then(normalize_owner) else {
            return json!({ "ok": false, "entry": null });
        };
        if current_owner_of(ctx, &owner.workspace_id).as_ref() != Some(&owner) {
            return json!({ "ok": false, "entry": null });
        }
        let found = self.load_window_history_rows(&owner).ok().and_then(|rows| {
            rows.into_iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(id))
        });
        json!({ "ok": true, "entry": found })
    }

    fn handle_window_history_save(&self, ctx: &ServerContext, req: Value) -> Value {
        let Some(context) = req.get("context") else {
            return json!({ "ok": false, "id": null });
        };
        let Some(owner) = context.get("owner").and_then(normalize_owner) else {
            return json!({ "ok": false, "id": null });
        };
        if current_owner_of(ctx, &owner.workspace_id).as_ref() != Some(&owner) {
            return json!({
                "ok": false,
                "id": null,
                "ownerReplaced": has_owner_replacement(ctx, &owner),
            });
        }
        let Some(resource) = context.get("resource") else {
            return json!({ "ok": false, "id": null });
        };
        if resource.get("kind").and_then(Value::as_str) != Some("interactive") {
            return json!({ "ok": false, "id": null });
        }
        let Some(reference) = resource.get("reference").and_then(normalize_reference) else {
            return json!({ "ok": false, "id": null });
        };
        if reference.owner != owner {
            return json!({ "ok": false, "id": null });
        }
        let Ok(summary) = self.read_text_summary(ctx, &reference) else {
            return json!({ "ok": false, "id": null });
        };
        let Ok(source_binding) = interactive_reading_source_binding(&owner, &reference) else {
            return json!({ "ok": false, "id": null });
        };
        let id = req
            .get("recoveryId")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("interactive-{}", uuid::Uuid::new_v4()));
        let mut request_obj = json!({
            "resource": {
                "kind": "interactive",
                "reference": serde_json::to_value(&reference).unwrap_or(Value::Null),
            }
        });
        if let Some(tab_id) = context.get("sourceTabId").filter(|v| !v.is_null()) {
            request_obj["sourceTabId"] = tab_id.clone();
        }
        if let Some(nav) = context.get("navigation").filter(|v| !v.is_null()) {
            request_obj["navigation"] = nav.clone();
        }
        let entry = json!({
            "id": id,
            "owner": serde_json::to_value(&owner).unwrap_or(Value::Null),
            "request": request_obj,
            "savedAt": now_iso(),
            "title": summary["title"],
            "sourceBinding": source_binding,
        });
        let Ok(owner_enc) = encode_json(&entry["owner"]) else {
            return json!({ "ok": false, "id": null });
        };
        let Ok(entry_enc) = encode_json(&entry) else {
            return json!({ "ok": false, "id": null });
        };
        let Ok(conn) = self.open_db_rw(&owner.workspace_id) else {
            return json!({ "ok": false, "id": null });
        };
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return json!({ "ok": false, "id": null });
        }
        let prev = Self::load_window_history_rows_from_conn(&conn, &owner_enc).unwrap_or_default();
        if conn
            .execute(
                "INSERT INTO presentation VALUES(?1, ?2, ?3, ?4) \
                 ON CONFLICT(category, id, owner) DO UPDATE SET body=excluded.body",
                params![CATEGORY_HISTORY, &id, &owner_enc, &entry_enc],
            )
            .is_err()
        {
            let _ = conn.execute_batch("ROLLBACK");
            return json!({ "ok": false, "id": null });
        }
        let mut keep: HashSet<String> = HashSet::new();
        keep.insert(id.clone());
        for row in prev
            .iter()
            .filter(|r| r.get("id").and_then(Value::as_str) != Some(id.as_str()))
            .take(7)
        {
            if let Some(rid) = row.get("id").and_then(Value::as_str) {
                keep.insert(rid.to_owned());
            }
        }
        for row in &prev {
            if let Some(rid) = row.get("id").and_then(Value::as_str)
                && !keep.contains(rid)
            {
                let _ = conn.execute(
                    "DELETE FROM presentation WHERE category=?1 AND id=?2 AND owner=?3",
                    params![CATEGORY_HISTORY, rid, &owner_enc],
                );
            }
        }
        if conn.execute_batch("COMMIT").is_err() {
            let _ = conn.execute_batch("ROLLBACK");
            return json!({ "ok": false, "id": null });
        }
        json!({ "ok": true, "id": id })
    }

    fn handle_window_history_remove(&self, ctx: &ServerContext, req: Value) -> Value {
        let Some(id) = req
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| interactive_token(s))
        else {
            return json!({ "ok": false });
        };
        let Some(owner) = req.get("owner").and_then(normalize_owner) else {
            return json!({ "ok": false });
        };
        if current_owner_of(ctx, &owner.workspace_id).as_ref() != Some(&owner) {
            return json!({ "ok": false });
        }
        let Ok(owner_val) = serde_json::to_value(&owner) else {
            return json!({ "ok": false });
        };
        let Ok(owner_enc) = encode_json(&owner_val) else {
            return json!({ "ok": false });
        };
        let Ok(conn) = self.open_db_rw(&owner.workspace_id) else {
            return json!({ "ok": false });
        };
        let changed = conn
            .execute(
                "DELETE FROM presentation WHERE category=?1 AND id=?2 AND owner=?3",
                params![CATEGORY_HISTORY, id, &owner_enc],
            )
            .unwrap_or(0);
        json!({ "ok": changed == 1 })
    }
}

/// Silence unused import warning for `INTERACTIVE_RESULT_PREFIX` / `Path` when refactored.
#[allow(dead_code)]
fn _keep_types(_: &Path) -> &'static str {
    INTERACTIVE_RESULT_PREFIX
}
