//! PreToolUse command hook. Each CLI receives a fresh private endpoint. Its
//! helper has no store access, tool dispatch or ability to grant permission.
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
};

const MAX: usize = 64 * 1024;
const DEADLINE: Duration = Duration::from_secs(2);

fn decision(allow: bool) -> Value {
    json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":if allow{"allow"}else{"deny"}}})
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Callback {
    nonce: String,
    id: String,
    session: String,
    cwd: PathBuf,
    tool: String,
    digest: String,
}
fn digest(value: &Value) -> io::Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(
            peer_protocol::javascript_json_string(value)
                .map_err(|_| io::Error::other("invalid arguments"))?
                .as_bytes()
        )
    ))
}
fn required<'a>(event: &'a Value, key: &str) -> io::Result<&'a str> {
    event[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(|| io::Error::other("invalid hook field"))
}
pub fn run_helper(socket: &Path, nonce: &str, input: impl Read) -> Value {
    let handle = || -> io::Result<bool> {
        let mut raw = vec![];
        input.take((MAX + 1) as u64).read_to_end(&mut raw)?;
        if raw.len() > MAX || uuid::Uuid::parse_str(nonce).is_err() {
            return Ok(false);
        }
        let event: Value = serde_json::from_slice(&raw)?;
        if event["hook_event_name"] != "PreToolUse" || !event["tool_input"].is_object() {
            return Ok(false);
        }
        let callback = Callback {
            nonce: nonce.into(),
            id: required(&event, "tool_use_id")?.into(),
            session: required(&event, "session_id")?.into(),
            cwd: required(&event, "cwd")?.into(),
            tool: required(&event, "tool_name")?.into(),
            digest: digest(&event["tool_input"])?,
        };
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(DEADLINE))?;
        stream.set_write_timeout(Some(DEADLINE))?;
        stream.write_all(&serde_json::to_vec(&callback)?)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut response = vec![];
        stream.take(1025).read_to_end(&mut response)?;
        let expected =
            json!({"id":callback.id,"digest":callback.digest,"nonce":nonce,"allow":true});
        Ok(response.len() <= 1024 && serde_json::from_slice::<Value>(&response)? == expected)
    };
    decision(handle().unwrap_or(false))
}

pub(super) struct Bridge {
    _private: tempfile::TempDir,
    socket: PathBuf,
    nonce: String,
    listener: UnixListener,
    projected: HashMap<String, (String, String, std::time::Instant)>,
    consumed: HashSet<String>,
}
impl Bridge {
    pub(super) fn new() -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::Builder::new()
            .prefix("ph-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let socket = dir.path().join("h");
        let listener = UnixListener::bind(&socket)?;
        Ok(Self {
            _private: dir,
            socket,
            nonce: uuid::Uuid::new_v4().to_string(),
            listener,
            projected: HashMap::new(),
            consumed: HashSet::new(),
        })
    }
    pub(super) fn revoke(&mut self) {
        self.projected.clear();
    }
    pub(super) fn settings(&self, helper: &Path) -> io::Result<String> {
        fn quote(path: &Path) -> io::Result<String> {
            Ok(format!(
                "'{}'",
                path.to_str()
                    .ok_or_else(|| io::Error::other("invalid helper path"))?
                    .replace('\'', "'\"'\"'")
            ))
        }
        Ok(json!({"hooks":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":
            format!("{} core claude-private-hook {} {}",quote(helper)?,quote(&self.socket)?,self.nonce),"timeout":3}]}]}}).to_string())
    }
    pub(super) fn observe(&mut self, id: &str, name: &str, args: &Value) -> io::Result<()> {
        if id.is_empty()
            || id.len() > 256
            || self.consumed.len() + self.projected.len() >= 512
            || self.consumed.contains(id)
            || self.projected.contains_key(id)
        {
            return Err(io::Error::other("invalid or duplicate tool request"));
        }
        self.projected.insert(
            id.into(),
            (
                name.into(),
                digest(args)?,
                std::time::Instant::now() + DEADLINE,
            ),
        );
        Ok(())
    }
    pub(super) async fn service(
        &mut self,
        group: u32,
        session: &str,
        scope: &Path,
        frozen: &RuntimeFrozenIdentity,
        lease: &str,
        allowed: &mut dyn FnMut(&RuntimeFrozenIdentity, &str, &str, &str, &str) -> bool,
    ) -> io::Result<()> {
        let (mut stream, _) = self.listener.accept().await?;
        let until = std::time::Instant::now() + DEADLINE;
        let received = async {
            let pid = stream
                .peer_cred()?
                .pid()
                .and_then(rustix::process::Pid::from_raw)
                .ok_or_else(|| io::Error::other("missing helper pid"))?;
            if rustix::process::getpgid(Some(pid))?.as_raw_nonzero().get() as u32 != group {
                return Err(io::Error::other("foreign helper"));
            }
            let mut bytes = Vec::new();
            (&mut stream)
                .take((MAX + 1) as u64)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() > MAX {
                return Err(io::Error::other("oversize callback"));
            }
            let cb: Callback = serde_json::from_slice(&bytes)?;
            if cb.nonce != self.nonce || cb.session != session || cb.cwd != scope {
                return Err(io::Error::other("foreign callback"));
            }
            let observed = self.projected.remove(&cb.id);
            let allow = self.consumed.len() < 512
                && self.consumed.insert(cb.id.clone())
                && observed.is_some_and(|(tool, digest, deadline)| {
                    tool == cb.tool && digest == cb.digest && std::time::Instant::now() < deadline
                })
                && allowed(frozen, lease, &cb.id, &cb.tool, &cb.digest)
                && std::time::Instant::now() < until;
            let reply = json!({"id":cb.id,"digest":cb.digest,"nonce":cb.nonce,"allow":allow});
            stream.write_all(&serde_json::to_vec(&reply)?).await?;
            stream.shutdown().await
        };
        tokio::time::timeout(DEADLINE, received)
            .await
            .map_err(|_| io::Error::other("callback timed out"))?
    }
}
