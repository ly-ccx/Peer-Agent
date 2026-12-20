use crate::{ProjectError, sha256_hex};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexPage {
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexWindow<T> {
    pub items: Vec<T>,
    pub snapshot_revision: String,
    pub next_cursor: Option<String>,
}

/// Pagination is tied to the filtered projection and cannot cross scope or
/// continue after a mutation would change the visible snapshot.
pub fn window<T: Serialize>(
    items: Vec<T>,
    scope: &impl Serialize,
    page: &IndexPage,
) -> Result<IndexWindow<T>, ProjectError> {
    let digest = serde_json::to_vec(&(scope, &items))
        .map_err(|_| ProjectError::code("INDEX_UNAVAILABLE"))?;
    let snapshot_revision = sha256_hex(&digest);
    let start = match page.cursor.as_deref() {
        Some(cursor) => cursor
            .split_once('.')
            .filter(|(revision, _)| *revision == snapshot_revision)
            .and_then(|(_, offset)| offset.parse::<usize>().ok())
            .filter(|offset| *offset > 0 && *offset < items.len())
            .ok_or_else(|| ProjectError::code("STALE_CURSOR"))?,
        None => 0,
    };
    let limit = page.limit.unwrap_or(30).clamp(1, 100);
    let end = start.saturating_add(limit);
    let next_cursor = (end < items.len()).then(|| format!("{snapshot_revision}.{end}"));
    Ok(IndexWindow {
        items: items.into_iter().skip(start).take(limit).collect(),
        snapshot_revision,
        next_cursor,
    })
}
