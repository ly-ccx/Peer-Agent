//! Test-only fixture helper for isolated `peer-bot-shell-smoke-*` homes.
//! Exercises real production `peer-store` / `peer-project-agent` v10 and legacy APIs.
use peer_project_agent::{BotDirectory, BotProfile, BotProfileStore};
use peer_store::{
    ConversationStore,
    matter::{
        MatterStore,
        v10::{Fence, MatterKernelV10, cutover::OfflineIsolation},
    },
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn assert_isolated_smoke_home(raw: &str) -> PathBuf {
    let home = Path::new(raw).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(home.starts_with(&temp));
    let is_smoke_home = home.ends_with("data")
        && home
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.to_string_lossy().starts_with("peer-bot-shell-smoke-"));
    let is_ui_fixture_home = home
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("peer-ui-fixture-test-"));
    assert!(
        is_smoke_home || is_ui_fixture_home,
        "refusing non-isolated fixture home: {}",
        home.display()
    );
    home
}

fn find_registered_bot(home: &Path, id: &str) -> Option<(BotProfile, String)> {
    let profiles = BotProfileStore::new(home);
    if let Some(profile) = profiles.read(id)
        && let Some(bot_id) = profile.registration_id.clone()
    {
        return Some((profile, bot_id));
    }
    for ws in profiles.list_workspace_ids() {
        let Some(profile) = profiles.read(&ws) else {
            continue;
        };
        let Some(bot_id) = profile.registration_id.clone() else {
            continue;
        };
        if profile.agent_conversation_id.as_deref() == Some(id)
            || profile.active_conversation_id.as_deref() == Some(id)
        {
            return Some((profile, bot_id));
        }
    }
    None
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn migrate_v10(home: &Path) {
    // Earlier fixture setup (`seedNativeLlmProviders`) may have booted an empty
    // v10 `matters.sqlite` with zero registered Bots. Clear that empty shell in
    // this verified isolated smoke home before running real offline cutover.
    let runtime_dir = home.join("project-runtime");
    for name in ["matters.sqlite", "matters.sqlite-wal", "matters.sqlite-shm"] {
        let path = runtime_dir.join(name);
        if path.exists() {
            std::fs::remove_file(&path).unwrap();
        }
    }
    MatterStore::new(home).create_legacy_fixture().unwrap();
    let offline = OfflineIsolation::acquire(home, true, true, true).unwrap();
    peer_project_agent::vnext::offline::migrate(&offline).unwrap();
    println!("{}", json!({ "ok": true }));
}

fn cutover_routines(home: &Path) {
    let receipt = peer_project_agent::routine_migration::cutover_legacy(home, "offline").unwrap();
    println!("{receipt}");
}

fn read_history(home: &Path, id: &str, max_pages: usize) {
    let Some((profile, bot_id)) = find_registered_bot(home, id) else {
        println!("null");
        return;
    };
    let dir = BotDirectory::new(home);
    let mut pages: Vec<Vec<Value>> = Vec::new();
    let mut before: Option<String> = None;
    let limit = if max_pages == 0 {
        usize::MAX
    } else {
        max_pages
    };
    for _ in 0..limit {
        let page = match dir.read_interactions(&profile.workspace_id, 100, before.as_deref()) {
            Ok(page) => page,
            Err(error) => {
                println!("{}", error.code);
                std::process::exit(1);
            }
        };
        pages.push(page.messages);
        match page.next_cursor {
            Some(cursor) if !cursor.is_empty() && before.as_deref() != Some(cursor.as_str()) => {
                before = Some(cursor);
            }
            _ => break,
        }
    }
    let mut messages = Vec::new();
    for page in pages.into_iter().rev() {
        messages.extend(page);
    }
    if let Ok(kernel) = MatterKernelV10::open_live(home)
        && let Ok(Some(logical)) = kernel.logical_for_bot(&profile.workspace_id, &bot_id)
        && let Ok(turns) =
            kernel.recent_diagnostic_turns(&profile.workspace_id, &bot_id, &logical, 50)
    {
        for turn in turns {
            let tid = turn["id"].as_str();
            if messages.iter().any(|m| m["id"].as_str() == tid) {
                continue;
            }
            if let Some(tid) = tid
                && let Some(pos) = messages
                    .iter()
                    .position(|m| m["turnId"].as_str() == Some(tid))
            {
                messages.insert(pos, turn);
            } else if let Some(at) = turn["createdAt"].as_str().filter(|s| !s.is_empty())
                && let Some(pos) = messages.iter().position(|m| {
                    m["createdAt"]
                        .as_str()
                        .is_some_and(|other| !other.is_empty() && other > at)
                })
            {
                messages.insert(pos, turn);
            } else {
                messages.push(turn);
            }
        }
        if let Ok(failures) =
            kernel.recent_provider_failures(&profile.workspace_id, &bot_id, &logical, 50)
        {
            for failure in failures {
                let fid = failure["id"].as_str();
                if !messages.iter().any(|m| m["id"].as_str() == fid) {
                    messages.push(failure);
                }
            }
        }
    }
    println!("{}", Value::Array(messages));
}

fn append_v10_message(home: &Path, profile: &BotProfile, bot_id: &str, message: &Value) {
    let ws = &profile.workspace_id;
    let mut kernel = MatterKernelV10::open_live(home).unwrap();
    let logical = kernel
        .logical_for_bot(ws, bot_id)
        .unwrap()
        .expect("registered logical conversation");
    let now = now_ms();
    let writer = match kernel.workspace_writer_state(ws).unwrap() {
        Some(state) if !state.owner.is_empty() && state.lease_until > now => state,
        Some(state) => kernel
            .acquire_or_renew_workspace_lease(
                ws,
                "bot-history-fixture",
                Some(state.generation),
                now,
                30_000,
            )
            .unwrap(),
        None => kernel
            .acquire_or_renew_workspace_lease(ws, "bot-history-fixture", None, now, 30_000)
            .unwrap(),
    };
    let fence = Fence {
        workspace: ws,
        owner: &writer.owner,
        generation: writer.generation,
        now,
    };
    let raw_id = message["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("fixture-reply");
    let mut msg = message.clone();
    if let Some(obj) = msg.as_object_mut() {
        obj.insert("id".into(), json!(format!("digest:{ws}:{raw_id}")));
        let created = obj
            .get("createdAt")
            .or_else(|| obj.get("at"))
            .cloned()
            .unwrap_or_else(|| json!("2026-12-19T00:00:00.000Z"));
        obj.insert("createdAt".into(), created);
        let mut meta = obj
            .get("meta")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        meta.insert("surfacing".into(), json!("digest"));
        meta.insert("digestDate".into(), json!(raw_id));
        obj.insert("meta".into(), Value::Object(meta));
    }
    let committed = kernel
        .enqueue_digest(fence, bot_id, &logical, &msg)
        .unwrap();
    while kernel
        .commit_next_timeline_item(fence, &logical)
        .unwrap()
        .is_some()
    {}
    println!("{}", json!({ "ok": true, "id": committed["id"] }));
}

fn main() {
    let request: Value = serde_json::from_reader(std::io::stdin()).unwrap();
    let home = assert_isolated_smoke_home(request["home"].as_str().unwrap());
    match request["action"].as_str() {
        Some("migrate_v10") => {
            migrate_v10(&home);
            return;
        }
        Some("cutover_routines") => {
            cutover_routines(&home);
            return;
        }
        Some("read_history") => {
            let id = request["id"].as_str().unwrap();
            let max_pages = request["maxPages"].as_u64().unwrap_or(0) as usize;
            read_history(&home, id, max_pages);
            return;
        }
        _ => {}
    }
    let id = request["id"].as_str().unwrap();
    let message = &request["message"];
    if message["kind"].as_str() == Some("agent_reply")
        && let Some((profile, bot_id)) = find_registered_bot(&home, id)
    {
        append_v10_message(&home, &profile, &bot_id, message);
        return;
    }
    if let Err(error) = ConversationStore::new(home).append_message_idempotent(
        id,
        message,
        message["at"].as_str().unwrap(),
        None,
    ) {
        println!("{}", error.code());
        std::process::exit(1);
    }
    println!("{}", json!({ "ok": true, "id": message["id"] }));
}
