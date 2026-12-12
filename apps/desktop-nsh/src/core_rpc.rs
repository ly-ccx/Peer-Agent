//! One isolated transport per generation. Never replay a mutation on reconnect.
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
type Reader = Box<dyn Read + Send>;
type Writer = Box<dyn Write + Send>;
pub struct Event {
    pub method: &'static str,
    pub request: V,
    pub value: V,
}
pub enum Wake {
    Frame(u64, V),
    Lost(u64),
    Command(String),
}
pub static BUS: std::sync::LazyLock<(async_channel::Sender<Wake>, async_channel::Receiver<Wake>)> =
    std::sync::LazyLock::new(|| async_channel::bounded(64));

struct Owned(Child);
impl Drop for Owned {
    fn drop(&mut self) {
        let until = Instant::now() + Duration::from_secs(3);
        while matches!(self.0.try_wait(), Ok(None)) {
            if Instant::now() >= until {
                let _ = self.0.kill();
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = self.0.wait();
    }
}
pub fn smoke() -> bool {
    env::args().any(|v| v == "--smoke")
}
fn connect() -> io::Result<(Owned, Reader, Writer, V)> {
    let mut init = json!({"protocolVersion":1,"client":{"name":"peer-nsh","version":"0.1.0"}});
    let daemon = !smoke() && env::var("PEER_CORE_DAEMON").as_deref() != Ok("0");
    let mut cmd = if smoke() {
        let mut c = Command::new(env::current_exe()?);
        c.arg("--mock-core");
        c
    } else {
        let root = std::path::PathBuf::from(env::var_os("HOME").unwrap());
        #[cfg(unix)]
        let scratch = std::path::PathBuf::from("/tmp");
        #[cfg(windows)]
        let scratch = env::temp_dir();
        assert!(
            root.parent() == Some(scratch.as_path())
                && root
                    .file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.starts_with("peer-nsh-"))
                && env::var_os("PEER_AGENT_HOME").unwrap() == root.join("data")
                && !root.is_symlink()
                && !root.join("data").is_symlink()
        );
        let endpoint = env::var("PEER_MODEL_BASE_URL").unwrap();
        assert!(
            endpoint
                .strip_prefix("http://127.0.0.1:")
                .and_then(|s| s.strip_suffix("/v1"))
                .and_then(|s| s.parse::<u16>().ok())
                .is_some()
        );
        let mut c = Command::new(env::var("PEER_NATIVE").unwrap());
        c.args(["core", if daemon { "--daemon" } else { "--stdio" }]);
        c
    };
    if !daemon {
        let mut child = Owned(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
        let out = child.0.stdout.take().unwrap();
        let input = child.0.stdin.take().unwrap();
        return Ok((child, Box::new(out), Box::new(input), init));
    }
    let mut child = Owned(cmd.stdin(Stdio::null()).stdout(Stdio::null()).spawn()?);
    let descriptor =
        std::path::PathBuf::from(env::var_os("PEER_AGENT_HOME").unwrap()).join("core-daemon.json");
    for _ in 0..400 {
        if child.0.try_wait()?.is_some() {
            break;
        }
        if let Ok(bytes) = std::fs::read(&descriptor)
            && let Ok(d) = serde_json::from_slice::<V>(&bytes)
            && d["pid"] == child.0.id()
            && d["authToken"].is_string()
            && let Some(endpoint) = d["endpoint"].as_str()
        {
            #[cfg(unix)]
            let socket = std::os::unix::net::UnixStream::connect(endpoint)?;
            #[cfg(windows)]
            let socket = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(endpoint)?;
            init["authToken"] = d["authToken"].clone();
            return Ok((child, Box::new(socket.try_clone()?), Box::new(socket), init));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::other("isolated daemon unavailable"))
}

pub struct Core {
    generation: u64,
    next: u64,
    pending: HashMap<u64, (&'static str, V, Instant)>,
    child: Option<Owned>,
    writer: Option<mpsc::SyncSender<V>>,
    retries: u8,
}
impl Core {
    pub fn start() -> Self {
        let mut c = Self {
            generation: 0,
            next: 0,
            pending: HashMap::new(),
            child: None,
            writer: None,
            retries: 0,
        };
        c.open();
        c
    }
    fn open(&mut self) {
        self.generation += 1;
        let g = self.generation;
        let (child, out, mut input, init) = match connect() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("Core: {e}");
                let _ = BUS.0.try_send(Wake::Lost(g));
                return;
            }
        };
        println!(
            "{}",
            json!({"generation":g,"corePid":child.0.id(),"daemon":init["authToken"].is_string()})
        );
        self.child = Some(child);
        let (tx, rx) = mpsc::sync_channel::<V>(64);
        self.writer = Some(tx);
        thread::spawn(move || {
            for frame in rx {
                if writeln!(input, "{frame}")
                    .and_then(|_| input.flush())
                    .is_err()
                {
                    let _ = BUS.0.send_blocking(Wake::Lost(g));
                    break;
                }
            }
        });
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<V>(&line) else {
                    break;
                };
                if v["jsonrpc"] != "2.0" || BUS.0.send_blocking(Wake::Frame(g, v)).is_err() {
                    break;
                }
            }
            let _ = BUS.0.send_blocking(Wake::Lost(g));
        });
        self.call("core.initialize", init);
    }
    fn write(&self, v: V) -> bool {
        self.writer.as_ref().is_some_and(|w| w.try_send(v).is_ok())
    }
    pub fn call(&mut self, method: &'static str, params: V) {
        self.next += 1;
        if !self.write(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params})) {
            let _ = BUS.0.try_send(Wake::Lost(self.generation));
        }
        self.pending
            .insert(self.next, (method, params, Instant::now()));
    }
    pub fn heartbeat(&mut self) {
        if self
            .pending
            .values()
            .any(|(_, _, t)| t.elapsed() > Duration::from_secs(15))
        {
            let _ = BUS.0.try_send(Wake::Lost(self.generation));
        } else if self.writer.is_some() {
            self.call("core.ping", json!({}));
        }
    }
    pub fn receive(&mut self, w: Wake) -> Vec<Event> {
        let mut out = vec![];
        match w {
            Wake::Lost(g) if g == self.generation => {
                for (_, (method, request, _)) in self.pending.drain() {
                    out.push(Event {
                        method,
                        request,
                        value: json!({"ok":false,"reason":"连接中断，操作结果未知"}),
                    });
                }
                out.push(Event {
                    method: "disconnected",
                    request: V::Null,
                    value: V::Null,
                });
                self.close();
                if self.retries < 2 {
                    self.retries += 1;
                    self.open();
                }
            }
            Wake::Frame(g, frame) if g == self.generation => {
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
                        json!({"rpc":method,"ok":value["ok"]!=false,"reason":value.get("code").or(value.get("reason"))})
                    );
                    out.push(Event {
                        method,
                        request,
                        value,
                    });
                }
            }
            _ => {}
        }
        out
    }
    fn close(&mut self) {
        self.write(json!({"jsonrpc":"2.0","id":self.next+1,"method":"core.shutdown","params":{"shutdownDaemon":true}}));
        self.writer.take();
        self.child.take();
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        self.close()
    }
}
pub fn mock() {
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let q: V = serde_json::from_str(&line).unwrap();
        let r = match q["method"].as_str().unwrap() {
            "core.initialize" => json!({"protocolVersion":1}),
            "runtime.manifests.list" => json!({"manifests":[{"displayName":"Peer Core"}]}),
            "project.bot.list" => {
                json!({"items":[{"profile":{"displayName":"Peer Desktop","workspaceId":"sandbox","agentConversationId":"demo"}}]})
            }
            "core.shutdown" => break,
            _ => json!({"ok":true}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":q["id"],"result":r}));
    }
}
pub fn handoff(ws: &V, card: &V, operation: String) -> V {
    json!({"workspaceId":ws,"sessionId":card["refs"]["sessionId"],"questionId":card["refs"]["questionId"],
        "cardId":card["cardId"],"operationId":operation,"action":"defer",
        "expectedTargetBranch":card["handoff"]["targetBranch"],"expectedTargetTip":card["handoff"]["targetTip"]})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_applies_backpressure() {
        let (tx, rx) = async_channel::bounded(64);
        for n in 0..64 {
            tx.try_send(Wake::Frame(1, json!(n))).unwrap();
        }
        assert!(tx.try_send(Wake::Lost(1)).is_err());
        for n in 0..64 {
            assert!(matches!(rx.try_recv(),Ok(Wake::Frame(1,v)) if v==n));
        }
    }
    #[test]
    fn owned_process_is_reaped() {
        let mut c = Command::new(env::current_exe().unwrap());
        let child = Owned(c.arg("--list").stdout(Stdio::null()).spawn().unwrap());
        let pid = child.0.id();
        drop(child);
        #[cfg(unix)]
        assert!(
            !Command::new("ps")
                .args(["-p", &pid.to_string()])
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        #[cfg(windows)]
        assert!(Command::new("powershell.exe").args(["-NoProfile","-Command",&format!("if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{exit 1}} else {{exit 0}}")]).status().unwrap().success());
    }
    #[cfg(windows)]
    #[test]
    fn local_pipe_roundtrip() {
        let pipe = format!("nsh-lab-{}", std::process::id());
        let script = format!(
            r#"$p=[IO.Pipes.NamedPipeServerStream]::new('{pipe}')
        [Console]::WriteLine('ready')
        $p.WaitForConnection()
        $p.WriteByte($p.ReadByte())
        $p.Dispose()"#
        );
        let mut server = Owned(
            Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut ready = String::new();
        BufReader::new(server.0.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), "ready");
        let mut client = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\{pipe}"))
            .unwrap();
        client.write_all(&[42]).unwrap();
        let mut b = [0];
        client.read_exact(&mut b).unwrap();
        assert_eq!(b, [42]);
        assert!(server.0.wait().unwrap().success());
    }
}
