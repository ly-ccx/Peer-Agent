//! Original Classic response shapes additionally fold input-prediction rows,
//! conversation metadata and historical model labels.
use peer_store::usage_queries;
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[derive(Deserialize)]
#[serde(
    tag = "view",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ClassicProjection {
    Stats {
        generated_at: Option<String>,
    },
    Daily {
        range: Option<String>,
        now: Option<String>,
        #[serde(default)]
        local_offset_minutes: i32,
    },
    Day {
        date: Option<String>,
        now: Option<String>,
        #[serde(default)]
        local_offset_minutes: i32,
    },
    CacheHitRate,
}
impl ClassicProjection {
    pub(super) fn collect(&self, home: &Path) -> Value {
        match self {
            Self::Stats { generated_at } => {
                usage_queries::collect_usage_stats(home, generated_at.as_deref())
            }
            Self::Daily {
                range,
                now,
                local_offset_minutes,
            } => usage_queries::collect_usage_daily(
                home,
                range.as_deref(),
                now.as_deref(),
                *local_offset_minutes,
            ),
            Self::Day {
                date,
                now,
                local_offset_minutes,
            } => usage_queries::collect_usage_day(
                home,
                date.as_deref(),
                now.as_deref(),
                *local_offset_minutes,
            ),
            Self::CacheHitRate => usage_queries::collect_cache_hit_rate(home),
        }
    }
}
