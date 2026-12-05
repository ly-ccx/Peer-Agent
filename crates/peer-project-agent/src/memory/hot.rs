//! Stable L7a selection. UTF-8 bytes bound token count for byte-fallback
//! tokenizers even for identifiers, escaped strings and mixed-script text.
use super::MemoryItem;
use serde_json::{Value, json};
use std::cmp::Reverse;

pub(crate) fn pool_bytes(window: Option<u64>, global: bool) -> usize {
    let total = usize::try_from((window.unwrap_or(32_000) / 50).min(2500)).unwrap_or(0);
    let user = total / 4;
    if global { user } else { total - user }
}

pub(crate) fn entry(item: &MemoryItem) -> Value {
    json!({"id":item.id,"scope":item.scope,"kind":item.kind,"trust":item.trust,"text":item.text})
}

pub(crate) fn select(mut items: Vec<MemoryItem>, window: Option<u64>) -> (Vec<MemoryItem>, usize) {
    if pool_bytes(window, false) + pool_bytes(window, true) < 128 {
        return (Vec::new(), 0);
    }
    let count = items.len();
    items.sort_by_cached_key(|m| {
        (
            m.scope == "user",
            m.kind != "responsibility",
            !m.pinned,
            Reverse(
                m.extra
                    .get("importance")
                    .and_then(Value::as_u64)
                    .unwrap_or(3),
            ),
            Reverse(crate::parse_iso_ms(&m.updated_at).unwrap_or(0)),
            m.id.clone(),
        )
    });
    let mut remaining = [
        pool_bytes(window, false).saturating_sub(128),
        pool_bytes(window, true),
    ];
    items.retain(|item| {
        let global = item.scope == "user";
        if global
            && item.kind != "user_profile"
            && !(item.pinned && matches!(item.kind.as_str(), "preference" | "user_preference"))
        {
            return false;
        }
        let size = entry(item).to_string().len() + 1;
        let pool = &mut remaining[usize::from(global)];
        if size > *pool {
            return false;
        }
        *pool -= size;
        true
    });
    let omitted = count - items.len();
    (items, omitted)
}
