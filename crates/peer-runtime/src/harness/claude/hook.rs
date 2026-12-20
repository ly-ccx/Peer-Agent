//! A private transport for the per-invocation PreToolUse decision. Only the
//! command helper sees the secret. The CLI settings contain its fixed command.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream as BlockingTcpStream},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use zeroize::Zeroizing;

pub(super) const TOKEN_ENV: &str = "PEER_CLAUDE_HOOK_TOKEN";
pub(super) const PORT_ENV: &str = "PEER_CLAUDE_HOOK_PORT";
const LIMIT: usize = 256 * 1024;
const HEADERS: usize = 4096;
const IO_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const REVIEW_BUDGET: Duration = Duration::from_secs(90);

pub(super) struct Hook {
    pub(super) listener: TcpListener,
    pub(super) token: Zeroizing<String>,
    pub(super) port: String,
}

#[derive(Deserialize)]
pub(super) struct Request {
    pub(super) session_id: String,
    pub(super) cwd: String,
    pub(super) hook_event_name: String,
    pub(super) tool_name: String,
    pub(super) tool_use_id: String,
    pub(super) tool_input: Value,
}

impl Hook {
    pub(super) async fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port().to_string();
        let mut random = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *random).map_err(|_| io::Error::other("hook entropy unavailable"))?;
        let token = random.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(Self {
            listener,
            token: Zeroizing::new(token),
            port,
        })
    }

    pub(super) fn settings(helper: &Path, path: &Path) -> io::Result<()> {
        let helper = helper
            .to_str()
            .filter(|path| !path.contains(['\r', '\n']))
            .ok_or_else(|| io::Error::other("invalid hook executable"))?;
        #[cfg(unix)]
        let handler = json!({
            "type":"command","timeout":100,"onFailure":"block",
            "command":format!("'{}' core --claude-pre-tool-use || exit 2", helper.replace('\'', "'\"'\"'")),
        });
        #[cfg(windows)]
        let handler = json!({
            "type":"command","timeout":100,"onFailure":"block","shell":"powershell",
            "command":format!("& '{}' core --claude-pre-tool-use; if ($LASTEXITCODE -ne 0) {{ exit 2 }}", helper.replace('\'', "''")),
        });
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        serde_json::to_writer(
            &mut file,
            &json!({"hooks":{"PreToolUse":[{"hooks":[handler]}]}}),
        )?;
        file.flush()
    }

    pub(super) async fn authenticate(&self, stream: TcpStream) -> Option<(TcpStream, Request)> {
        let mut reader = BufReader::new(stream);
        let request =
            tokio::time::timeout(IO_TIMEOUT, read_request(&mut reader, &self.token)).await;
        match request {
            Ok(Ok(body)) => Some((reader.into_inner(), body)),
            Ok(Err(status)) => {
                let _ = respond(reader.get_mut(), status, &[]).await;
                None
            }
            Err(_) => None,
        }
    }
}

async fn read_request(
    reader: &mut BufReader<TcpStream>,
    token: &str,
) -> Result<Request, &'static str> {
    let mut headers = String::new();
    let mut limited = (&mut *reader).take(HEADERS as u64);
    limited
        .read_line(&mut headers)
        .await
        .map_err(|_| "400 Bad Request")?;
    if headers != "POST /pre-tool-use HTTP/1.1\r\n" {
        return Err("400 Bad Request");
    }
    let mut length = None;
    let mut signature = None;
    loop {
        let mut line = Zeroizing::new(String::new());
        limited
            .read_line(&mut line)
            .await
            .map_err(|_| "400 Bad Request")?;
        if *line == "\r\n" {
            break;
        }
        let (name, value) = line
            .strip_suffix("\r\n")
            .and_then(|line| line.split_once(':'))
            .ok_or("400 Bad Request")?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("authorization") {
            if signature.is_some() {
                return Err("400 Bad Request");
            }
            signature = Some(Zeroizing::new(
                value.strip_prefix("Bearer ").unwrap_or("").to_owned(),
            ));
        } else if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err("400 Bad Request");
            }
            length = Some(value.parse::<usize>().map_err(|_| "400 Bad Request")?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("400 Bad Request");
        }
    }
    if !signature.is_some_and(|signature| same_token(signature.as_bytes(), token.as_bytes())) {
        return Err("401 Unauthorized");
    }
    let length = length
        .filter(|length| (1..=LIMIT).contains(length))
        .ok_or("413 Payload Too Large")?;
    let mut body = Zeroizing::new(vec![0; length]);
    reader
        .read_exact(&mut body)
        .await
        .map_err(|_| "400 Bad Request")?;
    serde_json::from_slice(&body).map_err(|_| "400 Bad Request")
}

fn same_token(received: &[u8], expected: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    bool::from(received.ct_eq(expected))
}

pub(super) fn decision(allowed: bool) -> Value {
    if allowed {
        json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}})
    } else {
        json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny",
            "permissionDecisionReason":"Peer did not authorize this tool call."}})
    }
}

pub(super) async fn reply(mut stream: TcpStream, allowed: bool) -> io::Result<()> {
    respond(
        &mut stream,
        "200 OK",
        decision(allowed).to_string().as_bytes(),
    )
    .await
}

pub(super) async fn reply_denied(mut stream: TcpStream, code: &'static str) -> io::Result<()> {
    let mut value = decision(false);
    value["hookSpecificOutput"]["permissionDecisionReason"] = json!(code);
    respond(&mut stream, "200 OK", value.to_string().as_bytes()).await
}

async fn respond(stream: &mut TcpStream, status: &str, body: &[u8]) -> io::Result<()> {
    tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_all(format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len(),
        ).as_bytes()).await?;
        stream.write_all(body).await?;
        stream.shutdown().await
    }).await.map_err(|_| io::Error::other("hook reply timed out"))?
}

pub fn run_claude_hook(input: impl Read) -> Value {
    let Ok(response) = call_peer(input) else {
        return decision(false);
    };
    if response == decision(true) {
        return response;
    }
    let reason = response["hookSpecificOutput"]["permissionDecisionReason"].as_str();
    if reason.is_some_and(|reason| {
        matches!(
            reason,
            "runtime_shell_permission_tier_denied"
                | "runtime_sandbox_unavailable"
                | "runtime_scope_unverified"
                | "runtime_private_hook_unavailable"
                | "runtime_egress_unverified"
                | "runtime_gateway_isolation_unverified"
                | "runtime_shell_entry_unverified"
                | "protected_command_denied"
        )
    }) {
        let mut deny = decision(false);
        deny["hookSpecificOutput"]["permissionDecisionReason"] = json!(reason);
        return deny;
    }
    decision(false)
}

fn call_peer(input: impl Read) -> io::Result<Value> {
    let invalid = || io::Error::other("invalid hook exchange");
    let port = std::env::var(PORT_ENV)
        .ok()
        .and_then(|p| p.parse().ok())
        .ok_or_else(invalid)?;
    let token = Zeroizing::new(std::env::var(TOKEN_ENV).map_err(|_| invalid())?);
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut body = Zeroizing::new(Vec::new());
    input.take((LIMIT + 1) as u64).read_to_end(&mut body)?;
    if body.is_empty() || body.len() > LIMIT {
        return Err(invalid());
    }
    let mut stream = BlockingTcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        IO_TIMEOUT,
    )?;
    stream.set_read_timeout(Some(REVIEW_BUDGET + IO_TIMEOUT * 2))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    write!(
        stream,
        "POST /pre-tool-use HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n",
        token.as_str(),
        body.len(),
    )?;
    stream.write_all(&body)?;
    let mut response = Vec::new();
    stream.take(HEADERS as u64).read_to_end(&mut response)?;
    let response = std::str::from_utf8(&response).map_err(|_| invalid())?;
    let (headers, content) = response.split_once("\r\n\r\n").ok_or_else(invalid)?;
    if !headers.starts_with("HTTP/1.1 200 OK\r\n") {
        return Err(invalid());
    }
    serde_json::from_str(content).map_err(|_| invalid())
}
