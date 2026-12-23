//! Task-scoped observation only. No global "current attempt" or credential data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartPhase {
    Signature,
    Discovery,
    Handoff,
    Launch,
    Handshake,
    GlobalBot,
    Roster,
}
tokio::task_local! {
    pub static OBSERVER: std::sync::Arc<dyn Fn(StartPhase) + Send + Sync>;
}
pub fn enter(phase: StartPhase) {
    let _ = OBSERVER.try_with(|watch| watch(phase));
}
