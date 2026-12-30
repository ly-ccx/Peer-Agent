//! Elapsed time belongs to a single run. Snapshots change its anchor, never tick the roster.
use super::{RuntimeSnapshot, active_worker_route_key};
use nsh_core::{
    prelude::*,
    time::{self, Instant},
};
use std::{collections::HashMap, time::Duration};

pub(in crate::ui) fn format_elapsed_sec(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m{:02}s", secs / 3600, secs / 60 % 60, secs % 60)
    }
}

pub(in crate::ui) fn format_elapsed_ms(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let tenths = ms.saturating_add(50) / 100;
    let mut label = format_elapsed_sec(tenths / 10);
    label.pop();
    format!("{label}.{}s", tenths % 10)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Anchor {
    at: Instant,
    elapsed_ms: u64,
    ticking: bool,
    queued: bool,
}
impl Anchor {
    fn at(self, now: Instant) -> u64 {
        if !self.ticking {
            return self.elapsed_ms;
        }
        self.elapsed_ms
            .saturating_add(now.saturating_duration_since(self.at).as_millis() as u64)
    }
}

pub(super) fn anchors(
    snapshot: &RuntimeSnapshot,
    previous: &HashMap<String, Anchor>,
) -> HashMap<String, Anchor> {
    let now = time::now();
    let wall = time::unix_ms() as u64;
    let mut clocks = HashMap::new();
    for bot in &snapshot.bots {
        for w in &bot.active_workers {
            let key = active_worker_route_key(&bot.workspace_id, w);
            let queued = matches!(w.status.as_str(), "queued" | "reserved");
            let ticking = snapshot.connected
                && (queued
                    || matches!(
                        w.status.as_str(),
                        "running"
                            | "verifying"
                            | "awaiting_approval"
                            | "waiting_agent"
                            | "stopping"
                            | "starting"
                            | "working"
                    ));
            let start = w
                .started_at
                .as_deref()
                .and_then(crate::local_time::instant)
                .and_then(|d| u64::try_from(d.timestamp_millis()).ok());
            let reported = w.elapsed_sec.saturating_mul(1000);
            let old = previous.get(&key).filter(|a| a.queued == queued).copied();
            // Sample the wall clock only on admission/reconnection. Otherwise a time
            // correction (or a stale snapshot) would drag an active stopwatch around.
            let source = if ticking && !old.is_some_and(|o| o.ticking) {
                start.map_or(reported, |s| wall.saturating_sub(s).max(reported))
            } else {
                reported
            };
            let elapsed = old.map_or(0, |a| a.at(now));
            let next = match old {
                // Repeated polls, cached lists and small wall clock drift cannot rewind
                // or restart the timer. Re-anchor on a real jump or reconnect.
                Some(a)
                    if a.ticking == ticking
                        && (source <= elapsed
                            || (ticking && source < elapsed.saturating_add(1000))) =>
                {
                    a
                }
                _ => Anchor {
                    at: now,
                    elapsed_ms: if ticking {
                        elapsed.max(source)
                    } else {
                        elapsed.max(reported)
                    },
                    ticking,
                    queued,
                },
            };
            clocks.insert(key, next);
        }
    }
    clocks
}

pub(in crate::ui) fn run_elapsed(start_ms: u64) -> Signal<String> {
    let origin = Anchor {
        at: time::now(),
        elapsed_ms: (time::unix_ms() as u64).saturating_sub(start_ms),
        ticking: true,
        queued: false,
    };
    label(move || Some(origin), 0)
}

pub(super) fn label(anchor: impl Fn() -> Option<Anchor> + 'static, initial: u64) -> Signal<String> {
    let text = signal(format_elapsed_sec(initial));
    effect(move || {
        let Some(clock) = anchor() else {
            return;
        };
        text.set(format_elapsed_sec(clock.at(time::now()) / 1000));
        if clock.ticking {
            let task = spawn(async move {
                loop {
                    let elapsed = clock.at(time::now());
                    let _ = text.try_set(format_elapsed_sec(elapsed / 1000));
                    timer(Duration::from_millis(1000 - elapsed % 1000)).await;
                }
            });
            cleanup(move || task.cancel());
        }
    });
    text
}
