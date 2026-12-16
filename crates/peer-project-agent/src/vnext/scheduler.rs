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
    /// Active bindings come from the current runtime configuration, never from the renderer.
    fn bindings(&self) -> &[BreakerBinding] {
        &[]
    }
    fn single_concurrency(&self, _: &Bot) -> bool {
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
        let mut slots = db::DueScheduleFilter::default();
        let mut background = HashMap::<Bot, CancellationToken>::new();
        let mut jobs = JoinSet::new();
        let mut pending = HashSet::new();
        let mut woke = false;
        let mut last = None;
        loop {
            if stop.is_cancelled() {
                return Ok(());
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let now = clock.wall_ms();
            self.counters.scheduler_polls.fetch_add(1, Relaxed);
            slots.open_breaker_bots = open_breakers(k, d.bindings(), now)?;
            for bot in &slots.busy_foreground_bots {
                if d.single_concurrency(bot) {
                    slots.open_breaker_bots.insert(bot.clone());
                }
            }
            let mut due = k.peek_next_due_work(now, &slots)?;
            due.ready_items.sort_by_key(|i| {
                (
                    i.kind != Input,
                    i.due_at_ms,
                    last.as_ref() == Some(&(i.workspace_id.clone(), i.bot_id.clone())),
                    i.key.clone(),
                )
            });
            let mut started = 0;
            for item in due.ready_items.into_iter().take(32) {
                let bot = (item.workspace_id.clone(), item.bot_id.clone());
                let token = stop.child_token();
                let lane = match item.kind {
                    Input => {
                        if d.single_concurrency(&bot)
                            && let Some(bg) = background.get(&bot)
                        {
                            bg.cancel()
                        }
                        slots.busy_foreground_bots.insert(bot.clone());
                        0
                    }
                    Mail => {
                        if d.single_concurrency(&bot) && slots.busy_foreground_bots.contains(&bot) {
                            continue;
                        }
                        background.insert(bot.clone(), token.clone());
                        slots.busy_background_bots.insert(bot.clone());
                        1
                    }
                    _ => 2,
                };
                let key = (
                    bot.clone(),
                    lane,
                    format!("{:?}", item.kind),
                    item.key.clone(),
                );
                if !pending.insert(key.clone()) {
                    continue;
                }
                let job = d.claim(k, item, now, token)?;
                jobs.spawn(async move { (key, job.await) });
                last = Some(bot);
                started += 1;
            }
            if started > 0 {
                self.counters.executed_batches.fetch_add(1, Relaxed);
            } else if woke && jobs.is_empty() {
                self.counters.empty_wakeups.fetch_add(1, Relaxed);
            }
            woke = false;
            let wait = async {
                if let Some(at) = due.next_wakeup_at_ms {
                    let delta =
                        Duration::from_millis(at.saturating_sub(clock.wall_ms()).max(0) as u64);
                    sleep_until(clock.monotonic() + delta).await;
                } else {
                    std::future::pending::<()>().await
                }
            };
            tokio::select! {
            biased;
            _=stop.cancelled()=>return Ok(()),
            Some(done)=jobs.join_next(),if !jobs.is_empty()=>{
            let (key,commit)=done.map_err(|_|Error::EffectUnknown)?;
            pending.remove(&key);
            let (bot,lane,..)=key;
            if lane==0{slots.busy_foreground_bots.remove(&bot);}
            if lane==1{background.remove(&bot);slots.busy_background_bots.remove(&bot);}
            commit(k,clock.wall_ms())?;
            }
            _=&mut notified=>woke=true,
            _=wait=>{},
            _=tokio::task::yield_now(),if started>0=>{}
            }
        }
    }
}
