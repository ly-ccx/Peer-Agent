//! Private stdio transport for the reviewed macOS helper. Only zero-prompt
//! preflight is open in this candidate. No generic upstream tool channel.

use crate::{DriverCompletion, Preflight, ReasonCode, Sha256Digest, sha256};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    time::Instant,
};

pub const SOURCE_VERSION: &str = "cua-driver-rs-v0.73.1";
pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_HELPER_FRAME: usize = 4096;
const MAX_EXECUTABLE: u64 = 128 * 1024 * 1024;

pub struct ManagedHelperPin {
    pub path: PathBuf,
    pub sha256: Sha256Digest,
    pub source_version: String,
    pub publisher: String,
}

/// Verifies the signed, sealed packaged path and its publisher. This authority
/// lives in Desktop's trusted packaging seam; it cannot come from a callback
/// supplied by the launched process.
pub trait HelperSignatureVerifier {
    fn verify_packaged_path(&self, path: &Path, publisher: &str) -> bool;
}

impl ManagedHelperPin {
    pub fn verify(&self, verifier: &dyn HelperSignatureVerifier) -> Result<(), ReasonCode> {
        let invalid = ReasonCode::HelperIdentity;
        if self.source_version != SOURCE_VERSION
            || self.publisher.is_empty()
            || !self.path.is_absolute()
            || self.sha256 == [0; 32]
            || self.path.canonicalize().map_err(|_| invalid)? != self.path
            || !verifier.verify_packaged_path(&self.path, &self.publisher)
        {
            return Err(invalid);
        }
        let file = File::open(&self.path).map_err(|_| invalid)?;
        let metadata = file.metadata().map_err(|_| invalid)?;
        if !metadata.is_file() || metadata.len() > MAX_EXECUTABLE {
            return Err(invalid);
        }
        let mut bytes = Vec::new();
        file.take(MAX_EXECUTABLE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid)?;
        if bytes.len() as u64 > MAX_EXECUTABLE || sha256(&bytes) != self.sha256 {
            return Err(invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperOperation {
    Hello,
    Preflight,
    Stop,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HelperRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: HelperOperation,
    pub protocol: u32,
    pub source_version: String,
    pub nonce: [u8; 32],
    pub core_generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperResponse {
    jsonrpc: String,
    id: u64,
    protocol: u32,
    source_version: String,
    nonce: [u8; 32],
    core_generation: u64,
    pid: u32,
    result: HelperResult,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum HelperResult {
    Hello,
    Preflight { facts: Preflight },
    Stopped { quiesced: bool },
}

pub struct ManagedHelperProtocol {
    pid: u32,
    generation: u64,
    nonce: [u8; 32],
    sequence: u64,
    pending: Option<HelperOperation>,
    closed: bool,
}

impl ManagedHelperProtocol {
    pub fn new(pid: u32, generation: u64) -> Result<Self, ReasonCode> {
        if pid == 0 || generation == 0 {
            return Err(ReasonCode::HelperIdentity);
        }
        let mut nonce = [0; 32];
        getrandom::getrandom(&mut nonce).map_err(|_| ReasonCode::HelperIdentity)?;
        Ok(Self {
            pid,
            generation,
            nonce,
            sequence: 0,
            pending: None,
            closed: false,
        })
    }

    pub fn request(&mut self, operation: HelperOperation) -> Result<HelperRequest, ReasonCode> {
        if self.closed {
            return Err(ReasonCode::HelperDetached);
        }
        if self.pending.is_some() || (self.sequence == 0) != (operation == HelperOperation::Hello) {
            self.closed = true;
            return Err(ReasonCode::HelperProtocol);
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(ReasonCode::HelperProtocol)?;
        self.pending = Some(operation);
        Ok(HelperRequest {
            jsonrpc: "2.0".into(),
            id: self.sequence,
            method: operation,
            protocol: PROTOCOL_VERSION,
            source_version: SOURCE_VERSION.into(),
            nonce: self.nonce,
            core_generation: self.generation,
        })
    }

    pub fn receive(&mut self, frame: &[u8]) -> Result<Option<Preflight>, ReasonCode> {
        let verdict = self.verify_response(frame);
        self.closed |= verdict.is_err() || self.pending == Some(HelperOperation::Stop);
        self.pending = None;
        verdict
    }

    fn verify_response(&self, frame: &[u8]) -> Result<Option<Preflight>, ReasonCode> {
        if self.closed {
            return Err(ReasonCode::HelperDetached);
        }
        if frame.len() > MAX_HELPER_FRAME {
            return Err(ReasonCode::HelperFrameTooLarge);
        }
        let mut deserializer = serde_json::Deserializer::from_slice(frame);
        let response = HelperResponse::deserialize(&mut deserializer)
            .map_err(|_| ReasonCode::HelperProtocol)?;
        deserializer.end().map_err(|_| ReasonCode::HelperProtocol)?;
        if response.jsonrpc != "2.0"
            || response.id != self.sequence
            || response.protocol != PROTOCOL_VERSION
            || response.source_version != SOURCE_VERSION
            || response.nonce != self.nonce
            || response.core_generation != self.generation
            || response.pid != self.pid
        {
            return Err(ReasonCode::HelperIdentity);
        }
        match (self.pending, response.result) {
            (Some(HelperOperation::Hello), HelperResult::Hello)
            | (Some(HelperOperation::Stop), HelperResult::Stopped { quiesced: true }) => Ok(None),
            (Some(HelperOperation::Preflight), HelperResult::Preflight { facts }) => {
                Ok(Some(facts))
            }
            _ => Err(ReasonCode::HelperProtocol),
        }
    }
}

/// Reads without allocating an unbounded attacker-controlled line.
pub fn read_frame(reader: &mut impl BufRead) -> Result<Vec<u8>, ReasonCode> {
    let mut frame = Vec::new();
    loop {
        let data = reader.fill_buf().map_err(|_| ReasonCode::HelperDetached)?;
        if data.is_empty() {
            return Err(ReasonCode::HelperDetached);
        }
        let newline = data.iter().position(|byte| *byte == b'\n');
        let count = newline.unwrap_or(data.len());
        if frame.len() + count > MAX_HELPER_FRAME {
            return Err(ReasonCode::HelperFrameTooLarge);
        }
        frame.extend_from_slice(&data[..count]);
        reader.consume(count + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(frame);
        }
    }
}

pub struct ManagedHelperClient {
    child: Mutex<Child>,
    state: Mutex<ClientState>,
}

struct ClientState {
    protocol: ManagedHelperProtocol,
    requests: mpsc::SyncSender<HelperRequest>,
    responses: mpsc::Receiver<Result<Vec<u8>, ReasonCode>>,
}

impl ManagedHelperClient {
    pub fn launch(
        pin: &ManagedHelperPin,
        verifier: &dyn HelperSignatureVerifier,
        generation: u64,
        deadline: Instant,
    ) -> Result<Self, ReasonCode> {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) || Instant::now() >= deadline {
            return Err(ReasonCode::HelperIdentity);
        }
        pin.verify(verifier)?;
        let mut child = Command::new(&pin.path)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ReasonCode::HelperDetached)?;
        let streams = (|| {
            // Bind the running process to the same reviewed root after spawn.
            pin.verify(verifier)?;
            let protocol = ManagedHelperProtocol::new(child.id(), generation)?;
            let stdin = child.stdin.take().ok_or(ReasonCode::HelperDetached)?;
            let stdout = child.stdout.take().ok_or(ReasonCode::HelperDetached)?;
            let (requests, outgoing) = mpsc::sync_channel(1);
            let (incoming, responses) = mpsc::sync_channel(1);
            spawn_writer(stdin, outgoing)?;
            spawn_reader(stdout, incoming)?;
            Ok(ClientState {
                protocol,
                requests,
                responses,
            })
        })();
        let state = match streams {
            Ok(state) => state,
            Err(reason) => {
                terminate(&mut child);
                return Err(reason);
            }
        };
        let client = Self {
            child: Mutex::new(child),
            state: Mutex::new(state),
        };
        client.exchange(HelperOperation::Hello, deadline)?;
        Ok(client)
    }

    pub fn preflight(&self, deadline: Instant) -> Result<Preflight, ReasonCode> {
        self.exchange(HelperOperation::Preflight, deadline)?
            .ok_or(ReasonCode::HelperProtocol)
    }

    pub fn stop(&self, deadline: Instant) -> DriverCompletion {
        let result = self.exchange(HelperOperation::Stop, deadline);
        self.close();
        if result.is_ok() {
            DriverCompletion::Quiesced
        } else {
            DriverCompletion::Unconfirmed
        }
    }

    pub fn ready(&self) -> bool {
        self.child
            .lock()
            .unwrap()
            .try_wait()
            .is_ok_and(|status| status.is_none())
    }

    pub fn close(&self) {
        terminate(&mut self.child.lock().unwrap());
    }

    fn exchange(
        &self,
        operation: HelperOperation,
        deadline: Instant,
    ) -> Result<Option<Preflight>, ReasonCode> {
        let result = (|| {
            let mut state = self
                .state
                .try_lock()
                .map_err(|_| ReasonCode::HelperProtocol)?;
            if !self.ready() || Instant::now() >= deadline {
                return Err(ReasonCode::HelperDetached);
            }
            let request = state.protocol.request(operation)?;
            state
                .requests
                .try_send(request)
                .map_err(|_| ReasonCode::HelperDetached)?;
            let response = state
                .responses
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| ReasonCode::HelperDetached)??;
            state.protocol.receive(&response)
        })();
        if result.is_err() {
            self.close();
        }
        result
    }
}

impl Drop for ManagedHelperClient {
    fn drop(&mut self) {
        self.close();
    }
}

fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_writer(
    mut writer: impl Write + Send + 'static,
    outgoing: mpsc::Receiver<HelperRequest>,
) -> Result<(), ReasonCode> {
    std::thread::Builder::new()
        .name("computer-use-helper-write".into())
        .spawn(move || {
            for request in outgoing {
                if serde_json::to_writer(&mut writer, &request).is_err()
                    || writer.write_all(b"\n").is_err()
                    || writer.flush().is_err()
                {
                    break;
                }
            }
        })
        .map(|_| ())
        .map_err(|_| ReasonCode::HelperDetached)
}

fn spawn_reader(
    reader: impl Read + Send + 'static,
    incoming: mpsc::SyncSender<Result<Vec<u8>, ReasonCode>>,
) -> Result<(), ReasonCode> {
    std::thread::Builder::new()
        .name("computer-use-helper-read".into())
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            loop {
                let next = read_frame(&mut reader);
                let failed = next.is_err();
                if incoming.send(next).is_err() || failed {
                    break;
                }
            }
        })
        .map(|_| ())
        .map_err(|_| ReasonCode::HelperDetached)
}

impl crate::DesktopOsDriver for ManagedHelperClient {
    fn ready(&self) -> bool {
        self.ready()
    }

    fn probe(&self, deadline: Instant) -> Result<Preflight, ReasonCode> {
        self.preflight(deadline)
    }

    fn identify(
        &self,
        _target: &crate::WindowStamp,
        _deadline: Instant,
    ) -> Result<crate::WindowFacts, ReasonCode> {
        Err(ReasonCode::UnsupportedAction)
    }

    fn supports(&self, _action: crate::ActionKind, _delivery: crate::DeliveryMode) -> bool {
        false
    }

    fn observe(
        &self,
        _primitive: &crate::Primitive<'_>,
        _guard: &mut dyn FnMut() -> Result<(), ReasonCode>,
    ) -> Result<crate::DriverObservation, ReasonCode> {
        Err(ReasonCode::UnsupportedAction)
    }

    fn dispatch(
        &self,
        _primitive: &crate::Primitive<'_>,
        _guard: &mut dyn FnMut() -> Result<(), ReasonCode>,
    ) -> Result<crate::DispatchResult, ReasonCode> {
        Err(ReasonCode::UnsupportedAction)
    }

    fn stop(&self, _epoch: u64, deadline: Instant) -> DriverCompletion {
        self.stop(deadline)
    }

    fn close(&self) {
        self.close();
    }
}
