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
        runtime_kind: Option<String>,
        generated_at: Option<String>,
    },
    Daily {
        runtime_kind: Option<String>,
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
            Self::Stats {
                generated_at,
                runtime_kind,
            } => usage_queries::stats_for_runtime(
                home,
                generated_at.as_deref(),
                runtime_kind.as_deref(),
            ),
            Self::Daily {
                runtime_kind,
                range,
                now,
                local_offset_minutes,
            } => usage_queries::daily_for_runtime(
                home,
                range.as_deref(),
                now.as_deref(),
                *local_offset_minutes,
                runtime_kind.as_deref(),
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
