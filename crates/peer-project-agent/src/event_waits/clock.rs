use chrono::{DateTime, SecondsFormat, Utc};
use std::{sync::OnceLock, time::Instant};
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}
pub struct HostClock;
impl Clock for HostClock {
    fn now_ms(&self) -> i64 {
        static LAST: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        static ORIGIN: OnceLock<(Instant, i64)> = OnceLock::new();
        let (start, utc) = ORIGIN.get_or_init(|| (Instant::now(), Utc::now().timestamp_millis()));
        let now = (utc + start.elapsed().as_millis() as i64).max(Utc::now().timestamp_millis());
        now.max(LAST.fetch_max(now, std::sync::atomic::Ordering::Relaxed))
    }
}
pub fn iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .expect("host clock in range")
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}
pub fn deadline(value: &str) -> Option<i64> {
    let dt = DateTime::parse_from_rfc3339(value).ok()?;
    Some(dt.timestamp_millis() + i64::from(dt.timestamp_subsec_nanos() % 1_000_000 != 0))
}
