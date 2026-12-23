//! Finite, task-scoped observations. Only internal stage names and numeric facts cross RPC.
use peer_protocol::runtime_manifest::RuntimeInstanceProbeResult;
use std::{cell::RefCell, collections::BTreeMap, time::Instant};
struct Trace {
    current: &'static str,
    since: Instant,
    timings: BTreeMap<String, u64>,
    exits: BTreeMap<String, u8>,
    companion: Option<String>,
}
tokio::task_local! {static TRACE:RefCell<Trace>;}
pub(super) async fn observe<T>(future: impl Future<Output = T>) -> T {
    TRACE
        .scope(
            RefCell::new(Trace {
                current: "resolve",
                since: Instant::now(),
                timings: BTreeMap::new(),
                exits: BTreeMap::new(),
                companion: None,
            }),
            future,
        )
        .await
}
pub(super) fn stage(name: &'static str) {
    let _ = TRACE.try_with(|state| {
        let mut s = state.borrow_mut();
        let elapsed = s.since.elapsed().as_millis() as u64;
        let key = s.current.to_string();
        *s.timings.entry(key).or_default() += elapsed;
        s.current = name;
        s.since = Instant::now();
    });
}
pub(super) fn exit(code: u8) {
    let _ = TRACE.try_with(|state| {
        let mut s = state.borrow_mut();
        let key = s.current.to_string();
        s.exits.insert(key, code);
    });
}
pub(super) fn companion(version: String) {
    let _ = TRACE.try_with(|s| s.borrow_mut().companion = Some(version));
}
pub(super) fn finish(result: &mut RuntimeInstanceProbeResult, failed: Option<&'static str>) {
    stage("done");
    TRACE.with(|s| {
        let mut s = s.borrow_mut();
        result.stage_elapsed_ms = std::mem::take(&mut s.timings);
        result.stage_exit_codes = std::mem::take(&mut s.exits);
        result.companion_version = s.companion.take();
        result.failure_stage = failed.map(str::to_owned);
    });
}
pub(super) fn current() -> &'static str {
    TRACE.try_with(|s| s.borrow().current).unwrap_or("resolve")
}
