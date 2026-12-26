use super::{Result, VNextError as Error, db};
use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::Notify,
    task::JoinSet,
    time::{Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;
pub trait Clock {
    fn wall_ms(&self) -> i64;
    fn monotonic(&self) -> Instant;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn wall_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
    }
    fn monotonic(&self) -> Instant {
        Instant::now()
    }
}
#[derive(Default)]
pub struct Counters {
    pub scheduler_polls: AtomicU64,
    pub empty_wakeups: AtomicU64,
    pub executed_batches: AtomicU64,
    pub isolated_commit_errors: AtomicU64,
    pub isolated_claim_errors: AtomicU64,
}

#[derive(Default, Debug, Clone, Copy)]
struct BackoffState {
    attempts: u32,
    retry_at_ms: i64,
}

fn source_name(kind: &db::DueKind) -> &'static str {
    use db::DueKind::*;
    match kind {
        Input => "input",
        InputExpiry => "input_expiry",
        Gate => "gate",
        GateExpiry => "gate_expiry",
        ReviewExpiry => "review_expiry",
        Mail => "mail",
        MailExpiry => "mail_expiry",
        WorkerAnswer => "worker_answer",
        Timeline => "timeline",
        TimelineExpiry => "timeline_expiry",
        Wait => "wait",
        Orphan => "orphan",
        Probe => "probe",
        RunExpiry => "run_expiry",
    }
}

fn backoff_delay_ms(workspace_id: &str, source: &str, attempts: u32) -> i64 {
    let shift = attempts.saturating_sub(1).min(6);
    let base = (1_000i64).saturating_mul(1i64 << shift).min(60_000);
    // Bounded deterministic jitter in [0, base/8) so repeated workspace errors
    // do not hot-spin or synchronize while staying deterministic in tests.
    let mut hash = 14_695_981_039_346_656_037u64;
    for byte in workspace_id.bytes().chain(source.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    hash ^= u64::from(attempts);
    let jitter_cap = (base / 8).max(1) as u64;
    let jitter = (hash % jitter_cap) as i64;
    base.saturating_add(jitter).min(60_000)
}
pub type Bot = (String, String);
pub type Commit = Box<dyn FnOnce(&mut db::MatterKernelV10, i64) -> Result<()> + Send>;
pub type Job = Pin<Box<dyn Future<Output = Commit> + Send>>;
pub struct BreakerBinding {
    pub bot: Bot,
    pub provider_ref: String,
    pub generation: i64,
    pub causes: Vec<peer_protocol::projection::CauseCode>,
}
pub fn open_breakers(
    k: &db::MatterKernelV10,
    bindings: &[BreakerBinding],
    now: i64,
) -> Result<HashSet<Bot>> {
    let mut open = HashSet::new();
    for binding in bindings {
        for cause in &binding.causes {
            let wire = serde_json::json!(cause);
            let code = wire.as_str().ok_or(Error::Incompatible)?;
            // A due probe is separate work. Never allow queued mail to race its claim.
            if k.is_model_breaker_open(
                &binding.bot.0,
                &binding.provider_ref,
                code,
                binding.generation,
                now,
            )? != db::ModelBreakerDecision::Closed
            {
                open.insert(binding.bot.clone());
                break;
            }
        }
    }
    Ok(open)
}
/// Claims are synchronous. Jobs own no store reference and return a fenced CAS.
pub trait Dispatcher {
    fn schedule_filter(&self) -> db::DueScheduleFilter {
        db::DueScheduleFilter::default()
    }

    /// Refresh runtime-backed breaker bindings before evaluating due work.
    fn refresh(&mut self, _k: &db::MatterKernelV10) {}

    /// Active bindings come from the current runtime configuration, never from the renderer.
    fn bindings(&self) -> &[BreakerBinding] {
        &[]
    }
    fn single_concurrency(&self, _: &Bot) -> bool {
        false
    }
    /// ADR 176 §3.2 Priority 3: when MainChat has user queued deliveries ready
    /// to auto-drain, defer background `worker_mailbox` (`Mail`) wakes until
    /// user queued follow-ups finish draining.
    fn defer_mail_for_user_queue(&self, _k: &db::MatterKernelV10, _workspace: &str) -> bool {
        false
    }
    fn claim(
        &mut self,
        k: &mut db::MatterKernelV10,
        item: db::DueItem,
        now: i64,
        cancel: CancellationToken,
    ) -> Result<Job>;
}
#[derive(Default)]
pub struct UnifiedScheduler {
    pub notify: Arc<Notify>,
    pub counters: Arc<Counters>,
}
impl UnifiedScheduler {
    pub fn wake(&self) {
        self.notify.notify_one()
    }
    pub fn enqueue(
        &self,
        k: &mut db::MatterKernelV10,
        op: db::Operation,
        l: &str,
        id: &str,
        text: &str,
    ) -> Result<String> {
        let a = k.enqueue_input(op, l, id, text)?;
        self.wake();
        Ok(a)
    }
    pub async fn run(
        &mut self,
        k: &mut db::MatterKernelV10,
        clock: &impl Clock,
        d: &mut impl Dispatcher,
        stop: CancellationToken,
    ) -> Result<()> {
        use db::DueKind::*;
        let mut flight = InFlight {
            slots: d.schedule_filter(),
            ..Default::default()
        };
        let mut woke = false;
        let mut last = None;
        let mut backoffs: HashMap<(String, db::DueKind), BackoffState> = HashMap::new();
        loop {
            if stop.is_cancelled() {
                return Ok(());
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let now = clock.wall_ms();
            self.counters.scheduler_polls.fetch_add(1, Relaxed);
            let mut lent = Vec::new();
            for key in &flight.pending {
                if key.1 == Lane::Foreground && k.foreground_lent(&key.2).unwrap_or(false) {
                    lent.push(key.clone());
                }
            }
            for key in lent {
                flight.release(key);
            }
            d.refresh(k);
            flight.slots.open_breaker_bots = match open_breakers(k, d.bindings(), now) {
                Ok(open) => open,
                Err(err) => {
                    eprintln!(
                        "[peer-scheduler] isolated breaker query error (continuing): {err:?}"
                    );
                    HashSet::new()
                }
            };
            for bot in &flight.slots.busy_foreground_bots {
                if d.single_concurrency(bot) {
                    flight.slots.open_breaker_bots.insert(bot.clone());
                }
            }
            flight.slots.backed_off_workspaces.clear();
            let mut earliest_backoff_ms: Option<i64> = None;
            for ((ws, kind), state) in &backoffs {
                if state.retry_at_ms > now {
                    flight
                        .slots
                        .backed_off_workspaces
                        .insert((ws.clone(), *kind));
                    earliest_backoff_ms = Some(
                        earliest_backoff_ms
                            .map_or(state.retry_at_ms, |prev| prev.min(state.retry_at_ms)),
                    );
                }
            }
            let due = match k.peek_next_due_work(now, &flight.slots) {
                Ok(due) => due,
                Err(err) => {
                    if flight.jobs.is_empty() {
                        return Err(err.into());
                    }
                    // Never drop active in-flight jobs across healthy workspaces on a
                    // transient store error; drain completions and retry after a short pause.
                    eprintln!(
                        "[peer-scheduler] isolated peek error while {} jobs in flight: {err:?}",
                        flight.jobs.len()
                    );
                    let retry_at = clock.monotonic() + Duration::from_secs(1);
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => return Ok(()),
                        Some(done) = flight.jobs.join_next(), if !flight.jobs.is_empty() => {
                            self.handle_job_completion(k, clock, &mut flight, &mut backoffs, done);
                        }
                        _ = &mut notified => woke = true,
                        _ = sleep_until(retry_at) => {}
                    }
                    continue;
                }
            };
            let mut ready_items = due.ready_items;
            ready_items.sort_by_key(|i| {
                (
                    i.kind != Input,
                    i.due_at_ms,
                    last.as_ref() == Some(&(i.workspace_id.clone(), i.bot_id.clone())),
                    i.key.clone(),
                )
            });
            let mut started = 0usize;
            for item in ready_items.into_iter().take(32) {
                let kind = item.kind;
                if kind == Mail && d.defer_mail_for_user_queue(k, &item.workspace_id) {
                    continue;
                }
                let source = source_name(&kind);
                let bkey = (item.workspace_id.clone(), kind);
                if let Some(state) = backoffs.get(&bkey)
                    && state.retry_at_ms > now
                {
                    earliest_backoff_ms = Some(
                        earliest_backoff_ms
                            .map_or(state.retry_at_ms, |prev| prev.min(state.retry_at_ms)),
                    );
                    continue;
                }
                let bot = (item.workspace_id.clone(), item.bot_id.clone());
                match flight.dispatch(k, d, item, now, &stop) {
                    Ok(true) => {
                        last = Some(bot);
                        started += 1;
                    }
                    Ok(false) => continue,
                    Err(err) => {
                        let entry = backoffs.entry(bkey).or_default();
                        entry.attempts = entry.attempts.saturating_add(1);
                        let delay = backoff_delay_ms(&bot.0, source, entry.attempts);
                        entry.retry_at_ms = now.saturating_add(delay);
                        earliest_backoff_ms = Some(
                            earliest_backoff_ms
                                .map_or(entry.retry_at_ms, |prev| prev.min(entry.retry_at_ms)),
                        );
                        self.counters.isolated_claim_errors.fetch_add(1, Relaxed);
                        eprintln!(
                            "[peer-scheduler] isolated claim error workspace={} source={} attempt={} backoff_ms={} err={:?}",
                            crate::redact_shell_output(&bot.0),
                            source,
                            entry.attempts,
                            delay,
                            err
                        );
                    }
                }
            }
            if started > 0 {
                self.counters.executed_batches.fetch_add(1, Relaxed);
            } else if woke && flight.jobs.is_empty() {
                self.counters.empty_wakeups.fetch_add(1, Relaxed);
            }
            woke = false;
            let next_wakeup = match (due.next_wakeup_at_ms, earliest_backoff_ms) {
                (Some(at), Some(retry_at)) => Some(at.min(retry_at)),
                (Some(at), None) => Some(at),
                (None, Some(retry_at)) => Some(retry_at),
                (None, None) => None,
            };
            let wait = async {
                if let Some(at) = next_wakeup {
                    let delta =
                        Duration::from_millis(at.saturating_sub(clock.wall_ms()).max(0) as u64);
                    sleep_until(clock.monotonic() + delta).await;
                } else {
                    std::future::pending::<()>().await
                }
            };
            tokio::select! {
                biased;
                _ = stop.cancelled() => return Ok(()),
                Some(done) = flight.jobs.join_next(), if !flight.jobs.is_empty() => {
                    self.handle_job_completion(k, clock, &mut flight, &mut backoffs, done);
                }
                _ = &mut notified => woke = true,
                _ = wait => {},
                _ = tokio::task::yield_now(), if started > 0 => {}
            }
        }
    }

    fn handle_job_completion(
        &self,
        k: &mut db::MatterKernelV10,
        clock: &impl Clock,
        flight: &mut InFlight,
        backoffs: &mut HashMap<(String, db::DueKind), BackoffState>,
        done: std::result::Result<(Key, Commit), tokio::task::JoinError>,
    ) {
        match done {
            Ok((key, commit)) => {
                let workspace_id = (key.0).0.clone();
                let kind = flight.release(key);
                let commit_now = clock.wall_ms();
                match commit(k, commit_now) {
                    Ok(()) => {
                        if let Some(kind) = kind {
                            backoffs.remove(&(workspace_id, kind));
                        }
                    }
                    Err(err) => {
                        self.counters.isolated_commit_errors.fetch_add(1, Relaxed);
                        if let Some(kind) = kind {
                            let source = source_name(&kind);
                            let entry = backoffs.entry((workspace_id.clone(), kind)).or_default();
                            entry.attempts = entry.attempts.saturating_add(1);
                            let delay = backoff_delay_ms(&workspace_id, source, entry.attempts);
                            entry.retry_at_ms = commit_now.saturating_add(delay);
                            eprintln!(
                                "[peer-scheduler] isolated commit error workspace={} source={} attempt={} backoff_ms={} err={:?}",
                                crate::redact_shell_output(&workspace_id),
                                source,
                                entry.attempts,
                                delay,
                                err
                            );
                        } else {
                            eprintln!(
                                "[peer-scheduler] isolated commit error workspace={} err={:?}",
                                crate::redact_shell_output(&workspace_id),
                                err
                            );
                        }
                    }
                }
            }
            Err(join_err) => {
                self.counters.isolated_commit_errors.fetch_add(1, Relaxed);
                eprintln!("[peer-scheduler] isolated worker join error: {join_err}");
            }
        }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
enum Lane {
    Foreground,
    Background,
    Other(std::mem::Discriminant<db::DueKind>),
}
type Key = (Bot, Lane, String);

#[derive(Default)]
struct InFlight {
    slots: db::DueScheduleFilter,
    background: HashMap<Bot, CancellationToken>,
    pending: HashSet<Key>,
    sources: HashMap<Key, db::DueKind>,
    jobs: JoinSet<(Key, Commit)>,
}

impl InFlight {
    fn dispatch(
        &mut self,
        k: &mut db::MatterKernelV10,
        d: &mut impl Dispatcher,
        item: db::DueItem,
        now: i64,
        stop: &CancellationToken,
    ) -> Result<bool> {
        use Lane::{Background, Foreground};
        let bot = (item.workspace_id.clone(), item.bot_id.clone());
        let single = d.single_concurrency(&bot);
        let lane = match item.kind {
            db::DueKind::Input => Foreground,
            db::DueKind::Mail | db::DueKind::Gate => Background,
            _ => Lane::Other(std::mem::discriminant(&item.kind)),
        };
        let key = (bot.clone(), lane, item.key.clone());
        if self.pending.contains(&key)
            || match key.1 {
                Foreground => self.slots.busy_foreground_bots.contains(&bot),
                Background => {
                    self.slots.busy_background_bots.contains(&bot)
                        || single && self.slots.busy_foreground_bots.contains(&bot)
                }
                _ => false,
            }
        {
            return Ok(false);
        }
        let kind = item.kind;
        let token = stop.child_token();
        let job = d.claim(k, item, now, token.clone())?;
        // Publish occupancy and preemption together, only after a durable claim.
        self.pending.insert(key.clone());
        self.sources.insert(key.clone(), kind);
        match key.1 {
            Foreground => {
                self.slots.busy_foreground_bots.insert(bot.clone());
                if single && let Some(bg) = self.background.get(&bot) {
                    bg.cancel();
                }
            }
            Background => {
                self.slots.busy_background_bots.insert(bot.clone());
                self.background.insert(bot, token);
            }
            _ => {}
        }
        self.jobs.spawn(async move { (key, job.await) });
        Ok(true)
    }

    fn release(&mut self, key: Key) -> Option<db::DueKind> {
        if !self.pending.remove(&key) {
            return None;
        }
        let kind = self.sources.remove(&key);
        let (bot, lane, _) = key;
        match lane {
            Lane::Foreground => {
                self.slots.busy_foreground_bots.remove(&bot);
            }
            Lane::Background => {
                self.background.remove(&bot);
                self.slots.busy_background_bots.remove(&bot);
            }
            _ => {}
        }
        kind
    }
}

#[cfg(test)]
#[path = "tests/scheduler.rs"]
mod tests;
