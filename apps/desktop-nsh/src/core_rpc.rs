//! One isolated transport per generation. Never replay a mutation on reconnect.
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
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
    Response(Event),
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
pub fn mock_mode() -> bool {
    smoke() || (env::args().any(|s| s == "--lab") && !env::args().any(|s| s == "--real-core"))
}
fn connect() -> io::Result<(Owned, Reader, Writer, V)> {
    let mut init = json!({"protocolVersion":1,"client":{"name":"peer-nsh","version":"0.1.0"}});
    let mock = mock_mode();
    let daemon = !mock && env::var("PEER_CORE_DAEMON").as_deref() != Ok("0");
    let mut cmd = if mock {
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

mod transport;
pub use transport::Core;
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
        $reader=[IO.StreamReader]::new($p)
        $writer=[IO.StreamWriter]::new($p,[Text.UTF8Encoding]::new($false))
        $q=$reader.ReadLine() | ConvertFrom-Json
        if ($q.jsonrpc -ne '2.0' -or $q.method -ne 'core.ping') {{exit 2}}
        $writer.WriteLine((@{{jsonrpc='2.0';id=$q.id;result=@{{ok=$true}}}} | ConvertTo-Json -Compress))
        $writer.Flush()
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
        writeln!(
            client,
            "{}",
            json!({"jsonrpc":"2.0","id":42,"method":"core.ping","params":{}})
        )
        .unwrap();
        let mut response = String::new();
        BufReader::new(client).read_line(&mut response).unwrap();
        assert_eq!(
            serde_json::from_str::<V>(&response).unwrap(),
            json!({"jsonrpc":"2.0","id":42,"result":{"ok":true}})
        );
        assert!(server.0.wait().unwrap().success());
    }
}
