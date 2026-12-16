//! ADR 162. Presentation only. No additional event log or execution authority.
mod detail;
mod projection;
mod redaction;
mod sources;
mod summary;
use crate::NativeProjectHost;
pub use detail::{QuietFeedError, read_quiet_item_detail};
use peer_protocol::quiet_feed::{
    QuietInspectTarget as Target, QuietTimelinePayload as Payload, quiet_feed_rank as rank, *,
};
use peer_store::{
    QuietWindow,
    bot_bus_store::BotBusStore,
    matter::{MatterStore, MatterStoreError, event_waits::EventWait},
};
pub use redaction::redact_quiet_preview;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
pub(crate) use summary::{attach_summary, publish_bus_summary, summarize};

const MAX_ITEMS_PER_SOURCE: usize = 128;
const MAX_QUIET_ITEMS_PER_PAGE: usize = 256;
#[derive(Clone, Copy)]
struct TimeWindow {
    start: i64,
    end: i64,
}
fn ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|v| v.timestamp_millis())
}
fn iso(n: i64) -> String {
    chrono::DateTime::from_timestamp_millis(n).map_or_else(
        || "~".into(),
        |d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    )
}
impl TimeWindow {
    fn new(raw: &QuietWindow, tail: bool, now: i64) -> Self {
        let start = match raw.first.as_deref().and_then(ms) {
            None if tail => now.saturating_sub(7 * 86400000),
            Some(at) if raw.has_more => at,
            _ => 0,
        };
        Self {
            start,
            end: if tail {
                i64::MAX
            } else {
                raw.before.as_deref().and_then(ms).unwrap_or(0)
            },
        }
    }
    fn contains(self, n: i64) -> bool {
        (self.start..self.end).contains(&n)
    }
}
pub struct QuietFeedProjector<'a> {
    pub data_home: &'a Path,
    pub host: &'a NativeProjectHost,
    pub workspace_id: &'a str,
}
pub fn project_quiet_feed(
    projector: QuietFeedProjector<'_>,
    raw: &QuietWindow,
    tail: bool,
) -> QuietFeedPage {
    let window = TimeWindow::new(raw, tail, chrono::Utc::now().timestamp_millis());
    let mut feed = QuietFeedPage {
        schema_version: QUIET_FEED_SCHEMA_VERSION,
        feed_version: String::new(),
        items: vec![],
        active_waits: vec![],
        truncated: false,
        degraded_sources: vec![],
    };
    let waits = projector
        .collect_wait_items(window, tail)
        .map(|(settled, mut live)| {
            feed.truncated |= live.len() > 32 || settled.len() > 64;
            live.truncate(32);
            feed.active_waits = live;
            settled.into_iter().take(64).collect()
        });
    for (source, result) in [
        (
            QuietFeedSource::Turns,
            if raw.degraded {
                Err(())
            } else {
                sources::collect_turn_items(&raw.turns, window)
            },
        ),
        (QuietFeedSource::Bus, projector.collect_bus_items(window)),
        (
            QuietFeedSource::Matters,
            projector.collect_matter_and_session_items(window),
        ),
        (QuietFeedSource::Waits, waits),
    ] {
        match result {
            Err(()) => feed.degraded_sources.push(source),
            Ok(mut items) => {
                items.sort_by(|a, b| b.sort_key.cmp(&a.sort_key));
                feed.truncated |= items.len() > MAX_ITEMS_PER_SOURCE;
                feed.items
                    .extend(items.into_iter().take(MAX_ITEMS_PER_SOURCE));
            }
        }
    }
    feed.items.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
    let mut seen = std::collections::HashSet::new();
    feed.items.retain(|i| seen.insert(i.id.clone()));
    let budget = MAX_QUIET_ITEMS_PER_PAGE - feed.active_waits.len();
    if feed.items.len() > budget {
        feed.truncated = true;
        feed.items.drain(..feed.items.len() - budget);
    }
    let bytes = serde_json::to_vec(&(
        feed.schema_version,
        &feed.items,
        &feed.active_waits,
        feed.truncated,
        &feed.degraded_sources,
    ))
    .expect("wire fields are JSON");
    feed.feed_version = format!("{:x}", Sha256::digest(bytes))[..16].into();
    feed
}

#[cfg(test)]
mod tests;
