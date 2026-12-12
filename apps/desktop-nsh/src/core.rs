//! Only the isolated host owns the stdio transport. No host capability handlers.
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    env,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread,
    time::{Duration, Instant},
};

pub struct Core {
    child: Child,
    rx: Receiver<V>,
    next: u64,
    pending: HashMap<u64, (&'static str, V, Instant)>,
}
pub struct Event {
    pub method: &'static str,
    pub request: V,
    pub value: V,
}
impl Core {
    pub fn start() -> Self {
        let root = env::var("HOME").unwrap();
        assert!(
            root.starts_with("/tmp/peer-nsh-")
                && !root[5..].contains('/')
                && env::var("PEER_AGENT_HOME").unwrap() == format!("{root}/data")
        );
        let endpoint = env::var("PEER_MODEL_BASE_URL").unwrap();
        assert!(
            endpoint
                .strip_prefix("http://127.0.0.1:")
                .and_then(|s| s.strip_suffix("/v1"))
                .and_then(|s| s.parse::<u16>().ok())
                .is_some()
        );
        let mut child = Command::new(env::var("PEER_NATIVE").unwrap())
            .args(["core", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Ok(frame) = serde_json::from_str::<V>(&line) else {
                    break;
                };
                if frame["jsonrpc"] != "2.0" || tx.send(frame).is_err() {
                    break;
                }
            }
        });
        let mut c = Self {
            child,
            rx,
            next: 0,
            pending: HashMap::new(),
        };
        c.call(
            "core.initialize",
            json!({"protocolVersion":1,"client":{"name":"peer-nsh","version":"0.1.0"}}),
        );
        c
    }
    fn write(&mut self, frame: V) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{frame}").expect("Core disconnected");
    }
    pub fn call(&mut self, method: &'static str, params: V) {
        self.next += 1;
        self.write(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}));
        self.pending
            .insert(self.next, (method, params, Instant::now()));
    }
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = vec![];
        while let Ok(frame) = self.rx.try_recv() {
            if frame["method"].is_string() {
                if !frame["id"].is_null() {
                    self.write(json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"Unsupported host request"}}));
                } else if frame["method"] == "project.bot.activity" {
                    out.push(Event {
                        method: "activity",
                        request: V::Null,
                        value: frame["params"]["activity"].clone(),
                    });
                }
            } else if let Some((method, request, _)) =
                frame["id"].as_u64().and_then(|id| self.pending.remove(&id))
            {
                let value = frame
                    .get("result")
                    .cloned()
                    .unwrap_or_else(|| json!({"ok":false,"reason":frame["error"]["message"]}));
                println!(
                    "{}",
                    json!({"rpc":method,"ok":value["ok"]!=false,"reason":value.get("reason").or(value.get("code"))})
                );
                out.push(Event {
                    method,
                    request,
                    value,
                });
            }
        }
        self.pending.retain(|_, (method, request, start)| {
            if start.elapsed() < Duration::from_secs(15) {
                return true;
            }
            out.push(Event {
                method,
                request: request.clone(),
                value: json!({"ok":false,"reason":"timeout · outcome unknown"}),
            });
            false
        });
        out
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        if let Some(mut input) = self.child.stdin.take() {
            let _ = writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":self.next+1,"method":"core.shutdown","params":{}})
            );
        }
        let _ = self.child.wait();
    }
}

pub fn handoff(ws: &V, card: &V, operation: String) -> V {
    json!({"workspaceId":ws,"sessionId":card["refs"]["sessionId"],"questionId":card["refs"]["questionId"],
        "cardId":card["cardId"],"operationId":operation,"action":"defer",
        "expectedTargetBranch":card["handoff"]["targetBranch"],"expectedTargetTip":card["handoff"]["targetTip"]})
}
