//! Original Classic response shapes additionally fold input-prediction rows,
//! conversation metadata and historical model labels.
use peer_store::usage_queries;
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[derive(Deserialize, serde::Serialize)]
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

    // Only compact responses are retained here. The Store owns the shared
    // unfiltered tail, so two distinct projections do not parse the same ledger.
    pub(super) async fn read(
        self,
        home: &Path,
        force: bool,
        scope: String,
    ) -> Result<Value, &'static str> {
        use std::{path::PathBuf, sync::LazyLock, time::Duration};
        static CACHE: LazyLock<super::cache::Cache<(PathBuf, String), Value>> =
            LazyLock::new(super::cache::Cache::new);
        let root = home.to_owned();
        let key = tokio::task::spawn_blocking(move || {
            let version = peer_store::usage_index::ledger_version(&root);
            let config = root
                .join("llm-providers.json")
                .symlink_metadata()
                .ok()
                .map(|m| peer_store::file_stat_token(&m));
            serde_json::json!([scope, version, config]).to_string()
        })
        .await
        .map_err(|_| "usage_projection_unavailable")?;
        let home = home.to_owned();
        let (v, _) = CACHE
            .read(
                (home.clone(), key),
                force,
                false,
                None,
                move |_| async move {
                    let result = tokio::task::spawn_blocking(move || self.collect(&home))
                        .await
                        .unwrap_or_default();
                    let ttl = if result.is_null() {
                        Duration::ZERO
                    } else {
                        Duration::from_secs(1)
                    };
                    (result, ttl)
                },
            )
            .await?;
        if v.is_null() {
            return Err("usage_projection_unavailable");
        }
        Ok((*v).clone())
    }
}
