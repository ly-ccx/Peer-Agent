//! A trusted host can install a source before admitting waits. No RPC accepts
//! endpoint configuration, signing material or an arbitrary credential path.
use super::*;
use peer_runtime::{
    CancellationToken,
    credentials::{HelperClient, Secret, WebhookSource},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const LIMIT: usize = 256 * 1024;

enum SigningKey {
    Helper(Arc<HelperClient>),
    Host(Arc<Secret>),
}

pub struct Registration<K = Arc<HelperClient>> {
    pub host: Arc<crate::NativeProjectHost>,
    pub workspace: String,
    pub source_id: String,
    pub generation: uuid::Uuid,
    pub helper: K,
    pub github: Option<Arc<github::Repository>>,
}
impl<K> Registration<K> {
    fn key(&self) -> String {
        crate::sha256_json(&json!([
            "event_waits",
            self.workspace,
            self.source_id,
            self.generation.to_string()
        ]))
    }
    /// The protected helper owns the bytes. A registered host only supplies
    /// this generation-scoped reference to the credential provisioning flow.
    pub fn credential_ref(&self) -> String {
        format!("mcp/{}/{}", self.key(), self.generation)
    }
}
struct SourceState {
    registration: Registration<SigningKey>,
    key: String,
    epoch: String,
    cancel: CancellationToken,
}
static ACTIVE: LazyLock<Mutex<HashMap<String, Weak<SourceState>>>> =
    LazyLock::new(Default::default);

impl SourceState {
    async fn secret(&self) -> Result<Arc<Secret>, Value> {
        let r = &self.registration;
        match &r.helper {
            SigningKey::Host(key) => Ok(key.clone()),
            SigningKey::Helper(helper) => helper
                .get(&r.credential_ref(), &self.cancel)
                .await
                .ok()
                .flatten()
                .map(Arc::new)
                .ok_or_else(unavailable),
        }
    }
    fn authorized(&self, home: &Path, ws: &str) -> bool {
        let r = &self.registration;
        r.workspace == ws
            && r.host.data_home() == home
            && !self.cancel.is_cancelled()
            && r.host.holds_lease_generation(ws, &self.epoch)
            && r.host.profiles().read(ws).is_some_and(|p| p.is_active())
    }
}
fn active(home: &Path, ws: &str) -> Vec<Arc<SourceState>> {
    let sources: Vec<_> = ACTIVE
        .lock()
        .map(|m| m.values().filter_map(Weak::upgrade).collect())
        .unwrap_or_default();
    sources
        .into_iter()
        .filter(|s| s.authorized(home, ws))
        .collect()
}
pub(super) fn repository(
    home: &Path,
    ws: &str,
    query: &Value,
) -> Option<(String, Arc<github::Repository>)> {
    let mut matches = active(home, ws).into_iter().filter_map(|s| {
        let repo = s.registration.github.clone()?;
        (query["repo"] == repo.name || query["repositoryId"] == repo.id)
            .then_some((s.key.clone(), repo))
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}
pub(super) fn prepare(home: &Path, ws: &str, f: Value) -> Result<Source, Value> {
    if !f.as_object().is_some_and(|o| o.len() == 3)
        || ["sourceId", "eventType", "subjectId"]
            .iter()
            .any(|k| !f[k].as_str().is_some_and(valid_operation))
    {
        return Err(invalid());
    }
    let mut matching = active(home, ws)
        .into_iter()
        .filter(|s| s.registration.github.is_none() && f["sourceId"] == s.registration.source_id);
    let source = matching.next().ok_or_else(unavailable)?;
    if matching.next().is_some() {
        return Err(unavailable());
    }
    Ok(Source {
        key: source.key.clone(),
        filter: f,
        cursor: json!({}),
    })
}

pub(super) fn restore(home: &Path, w: &EventWait) -> bool {
    let Some(s) = active(home, &w.bot_id)
        .into_iter()
        .find(|s| s.key == w.source_id)
    else {
        return false;
    };
    if s.registration.github.is_none() {
        return w.kind == "webhook";
    }
    apply(&s, None).is_ok()
}

/// Bind one loopback receiver per approved source generation. Dropping the
/// cancellation token's owner should be accompanied by cancellation.
pub async fn listen(
    r: Registration,
    cancel: CancellationToken,
) -> Result<std::net::SocketAddr, Value> {
    bind(
        Registration {
            host: r.host,
            workspace: r.workspace,
            source_id: r.source_id,
            generation: r.generation,
            github: r.github,
            helper: SigningKey::Helper(r.helper),
        },
        cancel,
        0,
    )
    .await
}

pub async fn activate(
    host: &Arc<crate::NativeProjectHost>,
    sources: &[WebhookSource],
    workspace: &str,
    cancel: &CancellationToken,
) {
    for source in sources.iter().filter(|s| s.workspace_id == workspace) {
        let registration = Registration {
            host: host.clone(),
            workspace: workspace.into(),
            source_id: source.source_id.clone(),
            generation: source.generation,
            github: None,
            helper: SigningKey::Host(source.secret.clone()),
        };
        if !active(host.data_home(), workspace)
            .iter()
            .any(|s| s.key == registration.key())
        {
            // Missing, invalid or busy sources stay unavailable at wait admission.
            let _ = bind(registration, cancel.child_token(), source.port).await;
        }
    }
}

async fn bind(
    r: Registration<SigningKey>,
    cancel: CancellationToken,
    port: u16,
) -> Result<std::net::SocketAddr, Value> {
    if !valid_operation(&r.source_id) || r.generation.get_version_num() != 4 {
        return Err(invalid());
    }
    let epoch = r.host.lease_epoch(&r.workspace).ok_or_else(unavailable)?;
    let key = r.key();
    let state = Arc::new(SourceState {
        registration: r,
        key: key.clone(),
        epoch,
        cancel,
    });
    let host = &state.registration.host;
    let ws = &state.registration.workspace;
    if !state.authorized(host.data_home(), ws)
        || !state
            .secret()
            .await
            .ok()
            .is_some_and(|s| s.expose().len() >= 32)
    {
        return Err(unavailable());
    }
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|_| unavailable())?;
    let addr = listener.local_addr().map_err(|_| unavailable())?;
    {
        let mut registry = ACTIVE.lock().map_err(|_| unavailable())?;
        if registry.get(&key).and_then(Weak::upgrade).is_some() {
            return Err(unavailable());
        }
        registry.insert(key.clone(), Arc::downgrade(&state));
    }
    recovery::ready(host.data_home(), ws);
    tokio::spawn(async move {
        let mut since = tokio::time::Instant::now();
        let mut used = 0;
        loop {
            let accepted = tokio::select! {
                _=state.cancel.cancelled()=>break,
                _=tokio::time::sleep(Duration::from_secs(1))=>{
                    let r = &state.registration;
                    if !state.authorized(r.host.data_home(),&r.workspace){break;}
                    continue;
                },
                a=listener.accept()=>a
            };
            let Ok((mut stream, peer)) = accepted else {
                break;
            };
            if since.elapsed() >= Duration::from_secs(1) {
                used = 0;
                since = tokio::time::Instant::now();
            }
            if !peer.ip().is_loopback() || used >= 16 {
                continue;
            }
            used += 1;
            let status =
                match tokio::time::timeout(Duration::from_secs(12), receive(&state, &mut stream))
                    .await
                {
                    Ok(Ok(())) => "204 No Content",
                    Ok(Err(e)) if e["code"] == "PERMISSION_DENIED" => "403 Forbidden",
                    Ok(Err(e)) if e["code"] == "IDEMPOTENCY_CONFLICT" => "409 Conflict",
                    _ => "400 Bad Request",
                };
            let _ = stream
                .write_all(
                    format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                        .as_bytes(),
                )
                .await;
        }
        if let Ok(mut registry) = ACTIVE.lock() {
            registry.remove(&key);
        }
        recovery::ready(
            state.registration.host.data_home(),
            &state.registration.workspace,
        );
    });
    Ok(addr)
}
type Headers = HashMap<String, String>;
fn length(h: &Headers) -> Result<usize, Value> {
    if h.contains_key("content-encoding")
        || h.contains_key("transfer-encoding")
        || h.get("content-type").and_then(|s| s.split(';').next()) != Some("application/json")
    {
        return Err(invalid());
    }
    h.get("content-length")
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=LIMIT).contains(n))
        .ok_or_else(invalid)
}
async fn receive(state: &Arc<SourceState>, stream: &mut TcpStream) -> Result<(), Value> {
    let mut buf = Vec::new();
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() >= 8192 {
            return Err(invalid());
        }
        buf.push(stream.read_u8().await.map_err(|_| invalid())?);
    }
    let mut lines = std::str::from_utf8(&buf)
        .map_err(|_| invalid())?
        .split("\r\n");
    if lines.next() != Some("POST / HTTP/1.1") {
        return Err(invalid());
    }
    let mut headers = Headers::new();
    for line in lines.take_while(|s| !s.is_empty()) {
        let (k, v) = line.split_once(':').ok_or_else(invalid)?;
        if k.is_empty()
            || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || headers
                .insert(k.to_ascii_lowercase(), v.trim().into())
                .is_some()
        {
            return Err(invalid());
        }
    }
    let mut raw = vec![0; length(&headers)?];
    stream.read_exact(&mut raw).await.map_err(|_| invalid())?;
    let r = &state.registration;
    let secret = state.secret().await?;
    let delivery = verify(
        &headers,
        &raw,
        &r.source_id,
        r.github.as_ref().map(|g| g.id),
        secret.expose().as_bytes(),
        HostClock.now_ms(),
    )?;
    let state = state.clone();
    tokio::task::spawn_blocking(move || apply(&state, Some(delivery)))
        .await
        .map_err(|_| unavailable())?
}

struct Delivery {
    id: String,
    digest: String,
    event: Value,
}
fn verify(
    h: &Headers,
    body: &[u8],
    source: &str,
    repo: Option<u64>,
    secret: &[u8],
    now: i64,
) -> Result<Delivery, Value> {
    if body.len() != length(h)? || secret.len() < 32 {
        return Err(invalid());
    }
    let get = |key: &str| h.get(key).map(String::as_str).ok_or_else(invalid);
    let denied = || json!({"code":"PERMISSION_DENIED"});
    let (id, input, sig) = if repo.is_some() {
        let id = get("x-github-delivery")?;
        if !valid_operation(id) {
            return Err(invalid());
        }
        (
            id,
            body.to_vec(),
            get("x-hub-signature-256").map_err(|_| denied())?,
        )
    } else {
        let ts = get("x-peer-timestamp")?;
        let nonce = get("x-peer-nonce")?;
        if !valid_operation(nonce)
            || nonce.len() < 16
            || ts
                .parse::<i64>()
                .ok()
                .is_none_or(|t| t.abs_diff(now / 1000) > 300)
            || get("x-peer-source")? != source
        {
            return Err(invalid());
        }
        let mut input = format!("v1\n{source}\n{ts}\n{nonce}\n").into_bytes();
        input.extend_from_slice(body);
        (
            nonce,
            input,
            get("x-peer-signature-256").map_err(|_| denied())?,
        )
    };
    let hex = sig
        .strip_prefix("sha256=")
        .filter(|s| s.len() == 64 && s.is_ascii())
        .ok_or_else(denied)?;
    let signature = (0..64)
        .step_by(2)
        .map(|n| u8::from_str_radix(&hex[n..n + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| denied())?;
    if !peer_store::matter::event_waits::verify_signature(secret, &input, &signature) {
        return Err(json!({"code":"PERMISSION_DENIED"}));
    }
    let data: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
    let event = if let Some(repo) = repo {
        if data["repository"]["id"] != repo
            || !matches!(
                get("x-github-event")?,
                "pull_request"
                    | "check_run"
                    | "check_suite"
                    | "workflow_run"
                    | "issue_comment"
                    | "pull_request_review"
                    | "status"
            )
        {
            return Err(invalid());
        }
        Value::Null
    } else {
        if !["eventType", "subjectId"]
            .iter()
            .all(|k| data[k].as_str().is_some_and(valid_operation))
        {
            return Err(invalid());
        }
        json!({"sourceId":source,"eventType":data["eventType"],"subjectId":data["subjectId"]})
    };
    Ok(Delivery {
        id: id.into(),
        digest: format!("{:x}", Sha256::digest(&input)),
        event,
    })
}
fn apply(state: &SourceState, delivery: Option<Delivery>) -> Result<(), Value> {
    let r = &state.registration;
    let home = r.host.data_home();
    let ws = &r.workspace;
    let sequence = recovery::sequence(home, ws);
    let _guard = sequence.lock().map_err(|_| unavailable())?;
    if !state.authorized(home, ws) {
        return Err(unavailable());
    }
    let db = store(home);
    // Reject replays before making any API call. Check again in the
    // committing transaction to cover a concurrent writer or lease rollover.
    let Some(waits) = db
        .read(ws, |tx| -> StoreResult<_> {
            let Some(tx) = tx else {
                return Ok(Some(Vec::new()));
            };
            if let Some(d) = &delivery
                && tx.seen_wait_delivery(&state.key, &d.id, &d.digest)?
            {
                return Ok(None);
            }
            tx.waits(None, Some("armed"), Some(&state.key), 0, -1)
                .map(Some)
        })
        .map_err(error)?
    else {
        // GitHub retries expect an idempotent acknowledgement. The native
        // protocol explicitly rejects reuse of a signed nonce.
        return if r.github.is_some() {
            Ok(())
        } else {
            Err(json!({"code":"IDEMPOTENCY_CONFLICT"}))
        };
    };
    let mut updates = vec![];
    for mut w in waits {
        let outcome = if let Some(repo) = &r.github {
            github::refresh(repo, &mut w)?
        } else {
            delivery
                .as_ref()
                .filter(|d| d.event == w.filter_json)
                .map(|_| json!({"reason":"webhook"}))
        };
        updates.push((w, outcome))
    }
    if !state.authorized(home, ws) {
        return Err(unavailable());
    }
    let changes = db
        .write(
            ws,
            registration(home, ws).as_deref(),
            |tx| -> StoreResult<Vec<_>> {
                let now = HostClock.now_ms();
                let mut changes = vec![];
                if let Some(d) = delivery
                    && !tx.receive_wait_delivery(&state.key, &d.id, &d.digest, now)?
                {
                    return if r.github.is_some() {
                        Ok(changes)
                    } else {
                        Err(Error::OperationConflict)
                    };
                }
                for (w, outcome) in updates {
                    if !tx.can_process(&w) {
                        continue;
                    }
                    let current = tx.wait(&w.wait_id)?;
                    if current.status != "armed" || current.version != w.version {
                        continue;
                    }
                    if let Some(outcome) = outcome {
                        changes.push(finish(tx, w, End::Fire(outcome), now)?);
                    } else if w.deadline_ms.is_some_and(|d| d <= now) {
                        changes.push(finish(tx, w, End::Deadline, now)?);
                    } else {
                        tx.advance_cursor(&w)?;
                    }
                }
                Ok(changes)
            },
        )
        .map_err(error)?;
    recovery::publish(home, ws, changes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adr160_signed_raw_bytes_skew_size_encoding_and_scope() {
        let body = br#"{"eventType":"ok","subjectId":"build","extra":"never-store"}"#;
        let mut h = Headers::from([
            ("content-length".into(), body.len().to_string()),
            ("content-type".into(), "application/json".into()),
            ("x-peer-source".into(), "fixture".into()),
            ("x-peer-timestamp".into(), "1000".into()),
            ("x-peer-nonce".into(), "abcdefghijklmnop".into()),
            (
                "x-peer-signature-256".into(),
                "sha256=f77f62d07039a7406ce22d5effcc8be1e29d634dcbea6de299aba01e5983b54e".into(),
            ),
        ]);
        let key = [b'q'; 32];
        let d = verify(&h, body, "fixture", None, &key, 1_300_000).unwrap();
        assert_eq!(
            d.event,
            json!({"sourceId":"fixture","eventType":"ok","subjectId":"build"})
        );
        assert!(verify(&h, body, "fixture", None, &key, 1_301_000).is_err());
        assert!(verify(&h, body, "another", None, &key, 1_000_000).is_err());
        assert!(verify(&h, body, "fixture", None, &[b'x'; 32], 1_000_000).is_err());
        let mut edited = *body;
        edited[2] = b'A';
        assert!(verify(&h, &edited, "fixture", None, &key, 1_000_000).is_err());
        h.remove("x-peer-signature-256");
        assert!(verify(&h, body, "fixture", None, &key, 1_000_000).is_err());
        h.insert("content-encoding".into(), "gzip".into());
        assert!(length(&h).is_err());
        h.remove("content-encoding");
        h.insert("content-length".into(), (LIMIT + 1).to_string());
        assert!(length(&h).is_err());
        h.insert("content-length".into(), LIMIT.to_string());
        assert_eq!(length(&h).unwrap(), LIMIT);
        h.insert("content-type".into(), "text/plain".into());
        assert!(length(&h).is_err());
        let github = br#"{"repository":{"id":42},"action":"completed"}"#;
        let mut native = Headers::from([
            ("content-length".into(), github.len().to_string()),
            ("content-type".into(), "application/json".into()),
            ("x-github-event".into(), "check_run".into()),
            ("x-github-delivery".into(), "a".into()),
            (
                "x-hub-signature-256".into(),
                "sha256=a61c07760eb9f3d392b29267ba4ae363bc3390a57cdc0976d3c457db26f25f9d".into(),
            ),
        ]);
        let one = verify(&native, github, "gh", Some(42), &key, 0).unwrap();
        native.insert("x-github-delivery".into(), "b".into());
        let two = verify(&native, github, "gh", Some(42), &key, 0).unwrap();
        assert_eq!(one.digest, two.digest);
        assert!(verify(&native, github, "gh", Some(7), &key, 0).is_err());
    }
}
