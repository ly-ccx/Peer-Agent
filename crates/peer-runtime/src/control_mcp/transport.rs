use super::{ControlError, ControlTool, PeerControlMcpServer, tools::empty_arguments};
#[cfg(unix)]
use crate::gateway_bridge::loopback::UnixLoopback;
use crate::gateway_bridge::loopback::{
    HttpRequest, HttpResponse, Loopback, bearer, body, json, read_body,
};
use http::{Method, Response, StatusCode, header};
use peer_protocol::{JsonLimits, decode_json_bounded};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const PROTOCOL_VERSION: &str = "2025-06-18";
const COMPAT_PROTOCOL_VERSION: &str = "2025-03-26";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
/// Keep this sentence aligned with `DIRECT_LEAD_NOTE` in peer-project-agent.
const DIRECT_LEAD_INSTRUCTIONS: &str = "When dispatch or handoff is available, supply a concise worker_title (10-28 chars) stating what this worker run will actually do. Use only tools listed for this turn. Visible tools: ";

pub struct ControlHttpMount {
    server: Loopback,
    #[cfg(unix)]
    unix: Option<UnixLoopback>,
    control: PeerControlMcpServer,
}

impl ControlHttpMount {
    pub(crate) fn discovery(&self) -> crate::CancellationToken {
        self.control.scope.discovered.clone()
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.server.address
    }

    pub fn endpoint(&self) -> String {
        format!("http://{}/mcp", self.local_addr())
    }

    pub fn socket_path(&self) -> Option<&std::path::Path> {
        #[cfg(unix)]
        {
            self.unix.as_ref().map(UnixLoopback::socket_path)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    pub fn socket_dir(&self) -> Option<&std::path::Path> {
        #[cfg(unix)]
        {
            self.unix.as_ref().map(UnixLoopback::socket_dir)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Use only in the managed engine's authenticated MCP connection config.
    pub fn bearer_token(&self) -> &str {
        self.control.scope.bearer.expose()
    }
}

impl Drop for ControlHttpMount {
    fn drop(&mut self) {
        self.control.scope.revoked.cancel();
    }
}

#[derive(Clone, Copy, Default)]
enum Handshake {
    #[default]
    New,
    Negotiated(&'static str),
    Ready(&'static str),
}

impl Handshake {
    fn version(self) -> Option<&'static str> {
        match self {
            Self::New => None,
            Self::Negotiated(version) | Self::Ready(version) => Some(version),
        }
    }
}

fn decode_message(bytes: &[u8]) -> Option<Value> {
    decode_json_bounded(
        bytes,
        JsonLimits {
            bytes: MAX_REQUEST_BYTES,
            depth: 24,
            nodes: 8192,
            string_bytes: MAX_REQUEST_BYTES,
        },
    )
    .ok()
    .map(|decoded| decoded.value)
}

fn valid_version_header(version: &str) -> bool {
    let bytes = version.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: ControlTool,
    #[serde(default)]
    arguments: Value,
    #[serde(default, rename = "_meta", deserialize_with = "present_meta")]
    meta: Option<Value>,
}

fn present_meta<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(value).map(Some)
}

fn valid_meta(meta: &Value) -> bool {
    meta.is_object()
        && meta
            .get("progressToken")
            .is_none_or(|token| token.is_string() || token.is_i64() || token.is_u64())
}

impl PeerControlMcpServer {
    pub async fn bind_http(&self) -> io::Result<ControlHttpMount> {
        self.bind_http_scoped(&crate::CancellationToken::new())
            .await
    }

    pub(crate) async fn bind_http_scoped(
        &self,
        cancel: &crate::CancellationToken,
    ) -> io::Result<ControlHttpMount> {
        let session = Arc::new(Mutex::new(Handshake::New));
        let control = self.clone();
        let tcp_session = session.clone();
        let server = Loopback::bind_scoped(cancel, move |request| {
            let (control, session) = (control.clone(), tcp_session.clone());
            async move { control.http(request, &session).await }
        })
        .await?;
        #[cfg(unix)]
        let unix = {
            let control = self.clone();
            let unix_session = session.clone();
            let spool_control = self.clone();
            let spool_session = session.clone();
            UnixLoopback::bind_scoped(
                cancel,
                self.scope.bearer.expose(),
                move |request| {
                    let (control, session) = (control.clone(), unix_session.clone());
                    async move { control.http(request, &session).await }
                },
                move |token, body_bytes| {
                    let (control, session) = (spool_control.clone(), spool_session.clone());
                    async move { control.spool_post(&token, &body_bytes, &session).await }
                },
            )
            .await
            .ok()
        };
        Ok(ControlHttpMount {
            server,
            #[cfg(unix)]
            unix,
            control: self.clone(),
        })
    }

    /// The launcher supplies a private pipe already bound to the managed
    /// instance. This transport does not consume a token from the wire.
    pub async fn serve_stdio<R, W>(&self, mut reader: R, mut writer: W) -> io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let session = Mutex::new(Handshake::New);
        let mut message = Vec::new();
        loop {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                return Ok(());
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(available.len(), |end| end + 1);
            if count > MAX_REQUEST_BYTES - message.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "overlong MCP message",
                ));
            }
            message.extend_from_slice(&available[..count]);
            reader.consume(count);
            if newline.is_some() {
                if let Some(response) = self.rpc(&session, decode_message(&message)).await {
                    writer.write_all(response.to_string().as_bytes()).await?;
                    writer.write_all(b"\n").await?;
                    writer.flush().await?;
                }
                message.clear();
            }
        }
    }

    #[cfg(unix)]
    async fn spool_post(
        &self,
        token: &str,
        bytes: &[u8],
        session: &Mutex<Handshake>,
    ) -> (u16, String) {
        if !self.scope.bearer.matches(token.as_bytes()) {
            self.audit(None, "UNAUTHORIZED");
            return (401, String::new());
        }
        if bytes.len() > MAX_REQUEST_BYTES {
            return (413, String::new());
        }
        let message = decode_message(bytes);
        match self.rpc(session, message).await {
            Some(value) => (200, value.to_string()),
            None => (202, String::new()),
        }
    }

    async fn http(&self, request: HttpRequest, session: &Mutex<Handshake>) -> HttpResponse {
        let status = |code| {
            Response::builder()
                .status(code)
                .body(body(""))
                .expect("fixed status")
        };
        if request.uri().path() != "/mcp" || request.uri().query().is_some() {
            return status(StatusCode::NOT_FOUND);
        }
        if !bearer(request.headers()).is_some_and(|token| self.scope.bearer.matches(token)) {
            self.audit(None, "UNAUTHORIZED");
            return status(StatusCode::UNAUTHORIZED);
        }
        if request.method() != Method::POST {
            let mut response = status(StatusCode::METHOD_NOT_ALLOWED);
            response
                .headers_mut()
                .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
            return response;
        }
        let (parts, incoming) = request.into_parts();
        let bytes = match read_body(incoming, MAX_REQUEST_BYTES).await {
            Ok(bytes) => bytes,
            Err(code) => return status(code),
        };
        let message = decode_message(&bytes);
        let initializing = message
            .as_ref()
            .is_some_and(|frame| frame["jsonrpc"] == "2.0" && frame["method"] == "initialize");
        let negotiated = session.lock().expect("MCP handshake").version();
        if !self.scope.is_revoked()
            && parts.headers.get(PROTOCOL_HEADER).is_some_and(|value| {
                let version = value.to_str().ok();
                if initializing {
                    !version.is_some_and(valid_version_header)
                } else {
                    !matches!(version, Some(PROTOCOL_VERSION | COMPAT_PROTOCOL_VERSION))
                        || negotiated.is_some_and(|agreed| version != Some(agreed))
                }
            })
        {
            return status(StatusCode::BAD_REQUEST);
        }
        match self.rpc(session, message).await {
            Some(value) => json(StatusCode::OK, value),
            None => status(StatusCode::ACCEPTED),
        }
    }

    async fn rpc(&self, session: &Mutex<Handshake>, message: Option<Value>) -> Option<Value> {
        let error = |id, code, message| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
        let Some(message) = message else {
            return Some(error(Value::Null, -32700, "PARSE_ERROR"));
        };
        let id = &message["id"];
        let notification = message.get("id").is_none();
        let Some(method) = message["method"].as_str().filter(|_| {
            message["jsonrpc"] == "2.0"
                && (notification || id.is_string() || id.is_i64() || id.is_u64())
        }) else {
            return Some(error(Value::Null, -32600, "INVALID_REQUEST"));
        };
        let fail = |kind: ControlError| error(id.clone(), -32001, kind.code());
        if self.scope.is_revoked() {
            self.audit(None, ControlError::ScopeRevoked.code());
            return (!notification).then(|| fail(ControlError::ScopeRevoked));
        }
        if notification {
            if method == "notifications/initialized" {
                let mut state = session.lock().expect("MCP handshake");
                if let Handshake::Negotiated(version) = *state {
                    *state = Handshake::Ready(version);
                }
            }
            return None;
        }
        let handshake = *session.lock().expect("MCP handshake");
        let params = &message["params"];
        let result = match method {
            "initialize" => {
                let cli = self.mode == Some(crate::harness::ControlSurfaceMode::CliFirst);
                if cli && params["protocolVersion"] != PROTOCOL_VERSION {
                    return Some(error(id.clone(), -32602, "INVALID_PARAMS"));
                }
                let protocol = match params["protocolVersion"].as_str() {
                    Some(COMPAT_PROTOCOL_VERSION) => COMPAT_PROTOCOL_VERSION,
                    Some(version) if !version.is_empty() => PROTOCOL_VERSION,
                    _ => return Some(error(id.clone(), -32602, "INVALID_PARAMS")),
                };
                let mut state = session.lock().expect("MCP handshake");
                *state = match *state {
                    Handshake::Ready(_) => Handshake::Ready(protocol),
                    _ => Handshake::Negotiated(protocol),
                };
                let mut result = json!({"protocolVersion":protocol,"serverInfo":{"name":"peer-control","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{}}});
                if cli {
                    result["peerCommands"] = json!(
                        self.visible_tools()
                            .map(ControlTool::wire_name)
                            .collect::<Vec<_>>()
                    );
                    if let Some(name) = params["peerHelp"].as_str()
                        && let Some(tool) = self.visible_tools().find(|t| t.wire_name() == name)
                    {
                        result["peerHelp"] = tool.definition(self.scope.spec());
                        result["peerInputRoot"] = json!(self.input_root);
                    }
                } else if self.mode == Some(crate::harness::ControlSurfaceMode::ThinReadOnlyMcp) {
                    result["instructions"] = json!("Read only. Use only listed tools.");
                } else if matches!(self.scope.spec().role, crate::harness::HarnessRole::Direct)
                    && self.scope.spec().matter_id.is_none()
                {
                    let names = self
                        .visible_tools()
                        .map(ControlTool::wire_name)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let mut note = format!("{DIRECT_LEAD_INSTRUCTIONS}{names}");
                    if self.visible(ControlTool::MatterDispatch) {
                        note.push_str(r#". Read-only matter_dispatch example: {"operation_id":"research-01","title":"Review","goal":"List gaps","done_means":["Report gaps"],"spec_body":"Review only","access_mode":"read_only","workspace_binding":"in_place"}"#);
                    }
                    result["instructions"] = json!(note);
                }
                result
            }
            "ping" => json!({}),
            "tools/list" | "tools/call" if !matches!(handshake, Handshake::Ready(_)) => {
                return Some(error(id.clone(), -32002, "INITIALIZATION_REQUIRED"));
            }
            "tools/list" => {
                let result = self.list();
                if !self.scope.is_revoked()
                    && result["tools"].as_array().is_some_and(|t| !t.is_empty())
                {
                    self.scope.discovered.cancel();
                }
                result
            }
            "tools/call" => {
                let Call {
                    name,
                    arguments,
                    meta,
                } = match serde_json::from_value::<Call>(params.clone()) {
                    Ok(call) => call,
                    Err(_) => {
                        self.audit(None, "INVALID_ENVELOPE");
                        return Some(fail(ControlError::InvalidArguments));
                    }
                };
                if meta.is_some_and(|value| !valid_meta(&value)) {
                    self.audit(Some(name), "INVALID_META");
                    return Some(fail(ControlError::InvalidArguments));
                }
                let arguments = match arguments {
                    Value::Null => empty_arguments(),
                    _ => arguments,
                };
                match self.execute(name, arguments).await {
                    Ok(result) => {
                        self.audit(
                            Some(name),
                            if result["structuredContent"]["effect"] == "not_dispatched" {
                                "INVALID_ARGUMENTS"
                            } else {
                                "RETURNED"
                            },
                        );
                        result
                    }
                    Err(kind) => {
                        self.audit(Some(name), kind.code());
                        return Some(fail(kind));
                    }
                }
            }
            _ => return Some(error(id.clone(), -32601, "METHOD_NOT_FOUND")),
        };
        if self.scope.is_revoked() {
            self.audit(None, ControlError::ScopeRevoked.code());
            return Some(fail(ControlError::ScopeRevoked));
        }
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        ControlAuditEvent, ControlCall, ControlError, ControlResult, McpScopeSpec, PeerControlHost,
        PeerControlMcpServer,
    };
    use super::*;
    use crate::manifest::ManifestCatalog;
    use peer_protocol::runtime_manifest::RuntimePermissionLevel;
    use std::sync::Arc;

    struct SilentHost;

    #[async_trait::async_trait]
    impl PeerControlHost for SilentHost {
        async fn dispatch(
            &self,
            _scope: &McpScopeSpec,
            _call: ControlCall,
            _cancel: &crate::CancellationToken,
        ) -> Result<ControlResult, ControlError> {
            Err(ControlError::ToolNotAllowed)
        }

        fn audit(&self, _event: ControlAuditEvent<'_>) {}
    }

    fn spec(
        role: crate::harness::HarnessRole,
        matter_id: Option<&str>,
        session_id: Option<&str>,
    ) -> McpScopeSpec {
        McpScopeSpec {
            group_principal: None,
            bot_id: "bot".into(),
            workspace_id: "workspace".into(),
            run_id: "run".into(),
            attempt_id: "try".into(),
            instance_id: "engine".into(),
            role,
            matter_id: matter_id.map(str::to_owned),
            session_id: session_id.map(str::to_owned),
            spec_path: None,
            report_target_path: None,
            allowed_tools: Default::default(),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: None,
        }
    }

    async fn initialize(
        role: crate::harness::HarnessRole,
        matter_id: Option<&str>,
        session_id: Option<&str>,
    ) -> Value {
        let server = PeerControlMcpServer::mount(
            ManifestCatalog::get("codex").expect("codex manifest"),
            spec(role, matter_id, session_id),
            Arc::new(SilentHost),
        )
        .expect("control mount");
        let session = Mutex::new(Handshake::New);
        let bytes = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "initialize",
            "params": {"protocolVersion": PROTOCOL_VERSION}
        }))
        .unwrap();
        server
            .rpc(&session, decode_message(&bytes))
            .await
            .expect("initialize reply")
    }

    #[tokio::test]
    async fn lead_instructions_reach_only_an_unbound_direct_chat() {
        use crate::harness::HarnessRole;
        let direct = initialize(HarnessRole::Direct, None, Some("conv-1")).await;
        assert_eq!(direct["result"]["instructions"], DIRECT_LEAD_INSTRUCTIONS);
        let worker = initialize(HarnessRole::Worker, None, Some("sess-1")).await;
        assert!(worker["result"].get("instructions").is_none(), "{worker}");
        let matter = initialize(HarnessRole::Direct, Some("m-1"), Some("m-1")).await;
        assert!(matter["result"].get("instructions").is_none(), "{matter}");
    }
}
