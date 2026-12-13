//! Each connection owns its own reader, priority writer and request table.
//! UI callers only reserve a slot and try_send. No socket or process I/O under the lock.
use super::*;
use crossbeam_channel::{Receiver, Sender, bounded, select_biased, tick};

const MAX_FRAME: usize = 64 * 1024 * 1024;
const MAX_PENDING: usize = 256;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq, Clone, Copy)]
enum RpcError {
    Overloaded,
    Disconnected,
    FrameTooLarge,
    InvalidFrame,
    Timeout,
    OutcomeUnknown,
}

fn frame(reader: &mut impl BufRead) -> Result<V, RpcError> {
    let mut bytes = Vec::new();
    loop {
        let buf = reader.fill_buf().map_err(|_| RpcError::Disconnected)?;
        if buf.is_empty() {
            return Err(RpcError::Disconnected);
        }
        let n = buf.iter().position(|b| *b == b'\n').unwrap_or(buf.len());
        if bytes.len() + n > MAX_FRAME {
            return Err(RpcError::FrameTooLarge);
        }
        let end = n < buf.len();
        bytes.extend_from_slice(&buf[..n]);
        reader.consume(n + usize::from(end));
        if end {
            break;
        }
    }
    let v: V = serde_json::from_slice(&bytes).map_err(|_| RpcError::InvalidFrame)?;
    if v["jsonrpc"] != "2.0" {
        return Err(RpcError::InvalidFrame);
    }
    Ok(v)
}
fn control(method: &str) -> bool {
    matches!(
        method,
        "core.initialize"
            | "core.ping"
            | "project.bot.stopResponse"
            | "project.bot.cancelSession"
            | "$/cancelRequest"
            | "core.shutdown"
    )
}

struct Pending {
    method: &'static str,
    params: V,
    sent: Instant,
    deadline: Instant,
}
impl Pending {
    fn finish(self, value: V) -> Event {
        println!(
            "{}",
            json!({"rpc":self.method,"ok":value["ok"]!=false,"reason":value.get("code").or(value.get("reason")),"elapsedMs":self.sent.elapsed().as_secs_f64()*1000.})
        );
        Event {
            method: self.method,
            request: self.params,
            value,
        }
    }
    fn fail(self, why: RpcError) -> Event {
        let code = format!("{why:?}");
        self.finish(json!({"ok":false,"reason":code,"code":code}))
    }
}

struct Link {
    next: u64,
    pending: HashMap<u64, Pending>,
    priority: Sender<V>,
    data: Sender<V>,
}
type Shared = Arc<Mutex<Option<Link>>>;

fn publish(event: Event) {
    let _ = BUS.0.send_blocking(Wake::Response(event));
}

impl Link {
    fn new() -> (Self, Receiver<V>, Receiver<V>) {
        let (priority, pc) = bounded(64);
        let (data, dc) = bounded(64);
        (
            Self {
                next: 0,
                pending: HashMap::new(),
                priority,
                data,
            },
            pc,
            dc,
        )
    }
    fn submit(&mut self, p: Pending) -> Result<(), Pending> {
        let high = control(p.method);
        // Keep headroom for protocol traffic even if every data slot is occupied.
        if self.pending.len() >= if high { MAX_PENDING } else { MAX_PENDING - 16 } {
            return Err(p);
        }
        self.next += 1;
        let id = self.next;
        let mut v = json!({"jsonrpc":"2.0","id":id,"method":p.method,"params":p.params});
        if let Some(map) = v["params"].as_object_mut() {
            map.remove("_selection");
            map.remove("_decision");
            map.remove("_flight");
            map.remove("_poll");
            map.remove("_force");
        }
        if (if high { &self.priority } else { &self.data })
            .try_send(v)
            .is_err()
        {
            return Err(p);
        }
        self.pending.insert(id, p);
        Ok(())
    }
    fn bootstrap(&mut self, attached: bool) -> Result<(), RpcError> {
        for (method, params) in crate::session::bootstrap(attached) {
            let sent = Instant::now();
            self.submit(Pending {
                method,
                params,
                sent,
                deadline: sent + TIMEOUT,
            })
            .map_err(|_| RpcError::Overloaded)?;
        }
        Ok(())
    }
    fn expire(&mut self, now: Instant) -> Vec<Pending> {
        self.pending
            .extract_if(|_, p| now >= p.deadline)
            .map(|(_, p)| p)
            .collect()
    }
}
pub struct Core {
    link: Shared,
    stop: Sender<()>,
    supervisor: Option<thread::JoinHandle<()>>,
}
impl Core {
    pub fn start() -> Self {
        let link = Arc::new(Mutex::new(None));
        let (stop, halt) = bounded(1);
        let shared = link.clone();
        let supervisor = thread::spawn(move || {
            for generation in 1..=3 {
                if generation > 1
                    && halt
                        .recv_timeout(Duration::from_millis(40 * generation))
                        .is_ok()
                {
                    return;
                }
                let why = match connect() {
                    Ok((child, out, input, init)) => {
                        println!(
                            "{}",
                            json!({"corePid":child.pid(),"ownership":if child.shared(){"attached_shared"}else{"owned_spawned"},"generation":generation,"daemon":init["authToken"].is_string()})
                        );
                        let result = serve(&shared, &halt, out, input, init, &child);
                        let old = shared.lock().unwrap().take();
                        if let Some(link) = old {
                            if result.is_ok() && !child.shared() {
                                let _ = link.priority.send_timeout(json!({"jsonrpc":"2.0","id":link.next+1,"method":"core.shutdown","params":{"shutdownIfLast":true}}),Duration::from_millis(100));
                            }
                            drop(link.data);
                            drop(link.priority);
                            for (_, p) in link.pending {
                                publish(p.fail(RpcError::OutcomeUnknown))
                            }
                        }
                        child.close();
                        match result {
                            Ok(()) => return,
                            Err(why) => why,
                        }
                    }
                    Err(e) => {
                        eprintln!("Core: {e}");
                        RpcError::Disconnected
                    }
                };
                println!("{}", json!({"lost":generation,"error":format!("{why:?}")}));
                publish(Event {
                    method: "disconnected",
                    request: V::Null,
                    value: V::Null,
                });
            }
        });
        Self {
            link,
            stop,
            supervisor: Some(supervisor),
        }
    }
    pub fn call(&self, method: &'static str, params: V) -> Result<(), Event> {
        let sent = Instant::now();
        let p = Pending {
            method,
            params,
            sent,
            deadline: sent + TIMEOUT,
        };
        let mut state = self.link.lock().unwrap();
        let Some(link) = state.as_mut() else {
            return Err(p.fail(RpcError::Disconnected));
        };
        link.submit(p).map_err(|p| p.fail(RpcError::Overloaded))
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        // Only after the host loop returned. Wake any producer blocked by a closed UI.
        BUS.1.close();
        let _ = self.stop.try_send(());
        self.supervisor.take().unwrap().join().unwrap();
    }
}

fn serve(
    shared: &Shared,
    halt: &Receiver<()>,
    out: Reader,
    mut input: Writer,
    init: V,
    lease: &Lease,
) -> Result<(), RpcError> {
    let attached = lease.shared();
    let daemon = init["authToken"].is_string();
    let lose_receipt =
        env::args().any(|a| a == "--lab") && env::args().any(|a| a == "--lose-receipt");
    let (mut link, priority, data) = Link::new();
    let (tx, frames) = bounded(64);
    let errors = tx.clone();
    thread::spawn(move || {
        let mut reader = BufReader::new(out);
        loop {
            let msg = frame(&mut reader);
            let last = msg.is_err();
            if tx.send(msg).is_err() || last {
                break;
            }
        }
    });
    thread::spawn(move || {
        loop {
            let v = select_biased! {
                recv(priority)->v=>v,
                recv(data)->v=>v,
            };
            let Ok(v) = v else { break };
            if writeln!(input, "{v}").and_then(|_| input.flush()).is_err() {
                let _ = errors.send(Err(RpcError::Disconnected));
                break;
            }
            if v["method"] == "core.shutdown" {
                break;
            }
        }
    });
    let now = Instant::now();
    link.submit(Pending {
        method: "core.initialize",
        params: init,
        sent: now,
        deadline: now + TIMEOUT,
    })
    .map_err(|_| RpcError::Overloaded)?;
    let mut opening = Some(link);
    let started = now;
    let clock = tick(Duration::from_millis(100));
    let ping = tick(Duration::from_secs(30));
    // If the window closes during handshake, finish authenticating an owned
    // daemon so that the server can still make its last-client decision.
    let defer_stop = crossbeam_channel::never();
    loop {
        select_biased! {
            recv(if daemon && !attached && opening.is_some(){&defer_stop}else{halt})->_=>return Ok(()),
            recv(clock)->_=>{
                let now=Instant::now();
                if opening.is_some(){
                    if now.duration_since(started)>=TIMEOUT{return Err(RpcError::Timeout)}
                    continue
                }
                let expired=shared.lock().unwrap().as_mut().unwrap().expire(now);
                for p in expired {
                    let failed=p.method=="core.ping";
                    publish(p.fail(RpcError::Timeout));
                    if failed {return Err(RpcError::Timeout)}
                }
            },
            recv(ping)->_=>{
                let sent=Instant::now();
                if let Some(link)=shared.lock().unwrap().as_mut(){
                    link.submit(Pending{method:"core.ping",params:V::Null,sent,deadline:sent+TIMEOUT}).map_err(|_|RpcError::Overloaded)?;
                }
            },
            recv(frames)->msg=>{
                let v=msg.map_err(|_|RpcError::Disconnected)??;
                let mut guard=shared.lock().unwrap();
                let link=opening.as_mut().or_else(||guard.as_mut()).unwrap();
                if v["method"].is_string(){
                    if !v["id"].is_null(){
                        link.priority.try_send(json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32601,"message":"Unsupported host request"}})).map_err(|_|RpcError::Overloaded)?;
                    } else if v["method"]=="project.bot.conversationChanged"{
                        drop(guard); publish(Event{method:"conversation_changed",request:V::Null,value:v["params"].clone()});
                    } else if v["method"]=="project.bot.changed"{
                        drop(guard);
                        publish(Event{method:"directory_changed",request:V::Null,value:V::Null});
                    } else if v["method"]=="project.bot.activity"{
                        drop(guard);
                        publish(Event{method:"activity",request:V::Null,value:v["params"]["activity"].clone()});
                    }
                }else if lose_receipt && v["result"]["input"]["inputId"].is_string() && v["id"].as_u64().and_then(|id|link.pending.get(&id)).is_some_and(|p|p.method=="project.bot.submitInput"){
                    // Drop one actual receipt at the transport boundary. The driver kills
                    // only this generation's child; EOF settles the still pending request.
                    println!("{}",json!({"heldReceipt":v["result"]["input"]["inputId"]}));
                }else if let Some(p)=v["id"].as_u64().and_then(|id|link.pending.remove(&id)){
                    let mut value=v.get("result").cloned().unwrap_or_else(||json!({"ok":false,"reason":v["error"]["message"]}));
                    if p.method=="core.initialize" {
                        if value["protocolVersion"]!=1 || (daemon && (value["server"]["name"]!="peer-core" || value["pid"]!=lease.pid())){return Err(RpcError::InvalidFrame)}
                        if halt.try_recv().is_ok() {
                            *guard=opening.take();
                            drop(guard);
                            publish(p.finish(value));
                            return Ok(())
                        }
                        value["attached"]=json!(attached);
                        link.bootstrap(attached)?;
                        *guard=opening.take();
                    }
                    drop(guard);
                    publish(p.finish(value));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pending(method: &'static str) -> Pending {
        let sent = Instant::now();
        Pending {
            method,
            params: V::Null,
            sent,
            deadline: sent + TIMEOUT,
        }
    }
    #[test]
    fn bootstrap_uses_only_repeatable_requests() {
        let (mut link, _, data) = Link::new();
        link.bootstrap(false).unwrap();
        let methods = data
            .try_iter()
            .map(|v| v["method"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(methods.first().unwrap(), "runtime.manifests.list");
        assert_eq!(methods.last().unwrap(), "project.bot.hostConfigure");
        assert!(methods.iter().all(|m| matches!(
            m.as_str(),
            "runtime.manifests.list" | "routine.list" | "project.bot.hostConfigure"
        )));
    }
    #[test]
    fn attachment_never_configures_the_shared_host() {
        let (mut link, _, data) = Link::new();
        link.bootstrap(true).unwrap();
        let calls = data
            .try_iter()
            .map(|v| v["method"].clone())
            .collect::<Vec<_>>();
        assert!(!calls.contains(&json!("project.bot.hostConfigure")));
        assert_eq!(calls.last(), Some(&json!("project.bot.list")));
    }
    #[test]
    fn local_stamps_stay_out_of_rpc() {
        let (mut link, _control, data) = Link::new();
        let mut request = pending("project.bot.actHandoffCard");
        request.params = json!({"_decision":"op","_selection":3,"operationId":"op","_flight":"flight","_poll":1,"_force":false});
        assert!(link.submit(request).is_ok());
        assert_eq!(
            data.try_recv().unwrap()["params"],
            json!({"operationId":"op"})
        );
        assert_eq!(link.pending[&1].params["_selection"], 3);
    }
    #[test]
    fn saturation_and_deadlines() {
        let (mut link, priority, data) = Link::new();
        for _ in 0..64 {
            assert!(link.submit(pending("read")).is_ok());
        }
        for _ in 0..128 {
            assert!(link.submit(pending("write")).is_err());
        }
        for method in [
            "core.ping",
            "project.bot.stopResponse",
            "project.bot.cancelSession",
            "core.shutdown",
        ] {
            assert!(link.submit(pending(method)).is_ok());
            assert_eq!(priority.try_recv().unwrap()["method"], method);
        }
        while link.pending.len() < MAX_PENDING {
            assert!(link.submit(pending("core.ping")).is_ok());
            priority.try_recv().unwrap();
        }
        assert!(link.submit(pending("write")).is_err());
        assert!(link.submit(pending("core.ping")).is_err());
        assert_eq!(data.len(), 64);
        link.pending.get_mut(&1).unwrap().deadline = Instant::now();
        assert_eq!(link.expire(Instant::now()).len(), 1);
        assert_eq!(link.expire(Instant::now() + TIMEOUT).len(), MAX_PENDING - 1);
    }
    #[test]
    fn reject_unterminated_oversize_before_parsing() {
        let mut input = BufReader::new(io::repeat(b'x').take(MAX_FRAME as u64 + 1));
        assert_eq!(frame(&mut input), Err(RpcError::FrameTooLarge));
    }
}
