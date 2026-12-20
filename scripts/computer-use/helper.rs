#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::json;
use std::io::{self, BufRead, Write};

const VERSION: &str = "cua-driver-rs-v0.73.1";
const MAX_FRAME: u64 = 4096;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Method {
    Hello,
    Preflight,
    Stop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    jsonrpc: String,
    id: u64,
    method: Method,
    protocol: u32,
    source_version: String,
    nonce: [u8; 32],
    core_generation: u64,
}

fn main() {
    if std::env::args_os().count() != 1 || run().is_err() {
        std::process::exit(1);
    }
}

fn run() -> Result<(), ()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut last = 0_u64;
    let mut session = None;
    loop {
        let mut bytes = Vec::new();
        use io::Read;
        input
            .by_ref()
            .take(MAX_FRAME + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(|_| ())?;
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() as u64 > MAX_FRAME || bytes.pop() != Some(b'\n') {
            return Err(());
        }
        let request: Request = serde_json::from_slice(&bytes).map_err(|_| ())?;
        if request.jsonrpc != "2.0"
            || request.protocol != 1
            || request.source_version != VERSION
            || Some(request.id) != last.checked_add(1)
            || request.nonce == [0; 32]
            || request.core_generation == 0
        {
            return Err(());
        }

        let binding = (request.nonce, request.core_generation);
        let stop = matches!(request.method, Method::Stop);
        let result = match request.method {
            Method::Hello if session.is_none() => {
                session = Some(binding);
                json!({"kind": "hello"})
            }
            Method::Preflight if session == Some(binding) => {
                // Direct non-prompting SDK probe. Do not initialize any upstream runtime.
                let permissions = cua_driver_sdk::current_mac_os_permission_status();
                let tag = |granted| if granted { "granted" } else { "not_granted" };
                json!({"kind": "preflight", "facts": {
                    "accessibility": tag(permissions.accessibility),
                    "screen_capture": tag(permissions.screen_recording)
                }})
            }
            Method::Stop if session == Some(binding) => {
                json!({"kind": "stopped", "quiesced": true})
            }
            _ => return Err(()),
        };
        last = request.id;
        let response = json!({
            "jsonrpc": "2.0", "id": request.id, "protocol": 1,
            "source_version": VERSION, "nonce": request.nonce,
            "core_generation": request.core_generation, "pid": std::process::id(), "result": result
        });
        serde_json::to_writer(&mut output, &response).map_err(|_| ())?;
        output
            .write_all(b"\n")
            .and_then(|()| output.flush())
            .map_err(|_| ())?;
        if stop {
            return Ok(());
        }
    }
}
