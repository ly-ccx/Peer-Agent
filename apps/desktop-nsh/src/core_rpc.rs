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
#[cfg(target_os = "macos")]
mod daemon;

pub fn isolated() -> bool {
    let Some(home) = env::var_os("HOME").map(std::path::PathBuf::from) else {
        return false;
    };
    #[cfg(unix)]
    let scratch = std::path::PathBuf::from("/tmp");
    #[cfg(windows)]
    let scratch = env::temp_dir();
    home.parent() == Some(scratch.as_path())
        && home
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("peer-nsh-"))
        && env::var_os("PEER_AGENT_HOME").is_some_and(|v| v == home.join("data"))
        && env::var_os("PEER_DATA_HOME").is_some_and(|v| v == home.join("data"))
        && !home.is_symlink()
        && !home.join("data").is_symlink()
}
pub fn data_home() -> io::Result<std::path::PathBuf> {
    let data = env::var_os("PEER_DATA_HOME")
        .or_else(|| env::var_os("PEER_AGENT_HOME"))
        .map(std::path::PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| std::path::PathBuf::from(p).join(".peer-agent")))
        .filter(|p| p.is_absolute() && !p.is_symlink())
        .ok_or_else(|| io::Error::other("invalid data home"))?;
    if !cfg!(target_os = "macos") && !isolated() {
        return Err(io::Error::other("lab only"));
    }
    Ok(data)
}
pub fn interactive() -> bool {
    env::args().any(|a| a == "--interactive")
        || (cfg!(target_os = "macos") && !mock_mode() && !isolated())
}
enum Lease {
    Exclusive(Owned),
    #[cfg(target_os = "macos")]
    Daemon {
        pid: u32,
        owner: Option<Child>,
        disconnect: std::os::unix::net::UnixStream,
    },
}
impl Lease {
    fn pid(&self) -> u32 {
        match self {
            Self::Exclusive(o) => o.0.id(),
            #[cfg(target_os = "macos")]
            Self::Daemon { pid, .. } => *pid,
        }
    }
    fn shared(&self) -> bool {
        match self {
            Self::Exclusive(_) => false,
            #[cfg(target_os = "macos")]
            Self::Daemon { owner, .. } => owner.is_none(),
        }
    }
    fn close(self) {
        #[cfg(target_os = "macos")]
        if let Self::Daemon {
            mut owner,
            disconnect,
            ..
        } = self
        {
            if let Some(child) = owner.as_mut() {
                // A surviving process may be serving another client. Never kill it.
                let until = Instant::now() + Duration::from_secs(3);
                while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            let _ = disconnect.shutdown(std::net::Shutdown::Both);
        }
    }
}
type Connection = (Lease, Reader, Writer, V);
fn connect() -> io::Result<Connection> {
    #[allow(unused_mut)]
    let mut init = json!({"protocolVersion":1,"client":{"name":"peer-nsh","version":env!("CARGO_PKG_VERSION")}});
    let mock = mock_mode();
    let daemon = !mock && (!isolated() || env::var("PEER_CORE_DAEMON").as_deref() != Ok("0"));
    let mut cmd = if mock {
        let mut c = Command::new(env::current_exe()?);
        c.arg("--mock-core");
        c
    } else {
        let data = data_home()?;
        let bin = env::current_exe()?
            .parent()
            .unwrap()
            .join("../Resources/bin");
        let native = if isolated() && env::var_os("PEER_NATIVE").is_some() {
            let endpoint = env::var("PEER_MODEL_BASE_URL").unwrap_or_default();
            if !endpoint
                .strip_prefix("http://127.0.0.1:")
                .and_then(|s| s.strip_suffix("/v1"))
                .is_some_and(|s| s.parse::<u16>().is_ok())
            {
                return Err(io::Error::other("invalid lab endpoint"));
            }
            std::path::PathBuf::from(env::var_os("PEER_NATIVE").unwrap())
        } else {
            bin.join("peer-native")
        };
        let mut c = Command::new(&native);
        if let Some(helper) = native
            .parent()
            .map(|p| p.join("peer-credential-helper"))
            .filter(|p| p.is_file())
        {
            c.env("PEER_CREDENTIAL_HELPER_PATH", helper);
        }
        c.env("PEER_AGENT_HOME", &data).env("PEER_DATA_HOME", &data);
        c.args(["core", if daemon { "--daemon" } else { "--stdio" }]);
        c
    };
    if !daemon {
        let mut child = Owned(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
        let out = child.0.stdout.take().unwrap();
        let input = child.0.stdin.take().unwrap();
        return Ok((
            Lease::Exclusive(child),
            Box::new(out),
            Box::new(input),
            init,
        ));
    }
    #[cfg(target_os = "macos")]
    return daemon::connect(&mut cmd, init);
    #[cfg(not(target_os = "macos"))]
    {
        let mut child = Owned(cmd.stdin(Stdio::null()).stdout(Stdio::null()).spawn()?);
        let descriptor = std::path::PathBuf::from(env::var_os("PEER_AGENT_HOME").unwrap())
            .join("core-daemon.json");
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
                return Ok((
                    Lease::Exclusive(child),
                    Box::new(socket.try_clone()?),
                    Box::new(socket),
                    init,
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(io::Error::other("isolated daemon unavailable"))
    }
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
