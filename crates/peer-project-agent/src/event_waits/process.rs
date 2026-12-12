//! Identity includes the run attempt and an unguessable per-spawn generation.
use super::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};
type Key = (PathBuf, String, String, String);
struct Handle {
    generation: String,
    observed: bool,
}
static LIVE: LazyLock<Mutex<HashMap<Key, Handle>>> = LazyLock::new(Default::default);

pub(crate) fn started(
    home: &Path,
    ws: &str,
    run: &str,
    attempt: &str,
) -> Box<dyn FnOnce(bool) + Send + Sync> {
    let key = (
        home.to_owned(),
        ws.to_owned(),
        run.to_owned(),
        attempt.to_owned(),
    );
    let generation = uuid::Uuid::new_v4().to_string();
    if let Ok(mut live) = LIVE.lock() {
        live.insert(
            key.clone(),
            Handle {
                generation: generation.clone(),
                observed: false,
            },
        );
    }
    Box::new(move |confirmed| {
        if let Ok(mut live) = LIVE.lock()
            && let Some(handle) = live.get(&key)
            && handle.generation == generation
        {
            let observed = handle.observed;
            live.remove(&key);
            if !observed {
                return;
            }
        }
        recovery::process_exit(key.0, key.1, generation, confirmed);
    })
}
pub(super) fn prepare(home: &Path, ws: &str, f: Value) -> Result<Source, Value> {
    let run = id("worker", &f["runId"]).map_err(error)?;
    let attempt = id("attempt", &f["attemptId"]).map_err(error)?;
    if f.as_object().is_none_or(|o| o.len() != 3) || f["processRef"] != format!("managed-{run}") {
        return Err(invalid());
    }
    let generation = LIVE
        .lock()
        .map_err(|_| unavailable())?
        .get_mut(&(home.into(), ws.into(), run.into(), attempt.into()))
        .map(|handle| {
            handle.observed = true;
            handle.generation.clone()
        })
        .ok_or_else(unavailable)?;
    Ok(Source {
        key: generation,
        filter: f,
        cursor: json!({}),
    })
}
pub(super) fn live(home: &Path, w: &EventWait) -> bool {
    prepare(home, &w.bot_id, w.filter_json.clone()).is_ok_and(|s| s.key == w.source_id)
}
