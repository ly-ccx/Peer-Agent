//! Owned cross-process fixture, never loaded by the production CLI.
use peer_protocol::RuntimeTurnUsage;
use peer_store::{ConversationStore, StoreError};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    time::Duration,
};
fn main() {
    let mut text = String::new();
    io::stdin()
        .take(1024 * 1024)
        .read_to_string(&mut text)
        .unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    let root = PathBuf::from(v["root"].as_str().unwrap());
    let result = (|| -> Result<Value, StoreError> {
        if v["op"] == "hold" {
            let file = root.join("usage/requests.jsonl");
            let lock = peer_store::DirectoryLock::acquire(&file, Duration::from_millis(100), None)?;
            println!("{}", json!({"phase":"locked"}));
            io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_millis(500));
            lock.release()?;
            return Ok(Value::Null);
        }
        let store = ConversationStore::new(&root);
        let id = v["id"].as_str().unwrap();
        if v["op"] == "recover" {
            store.fixture_recover_legacy_usage()?;
            return Ok(store.read_metadata(id)?.metadata.unwrap());
        }
        if v["op"] == "drain" {
            store.resume_usage_delivery();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let pending = match ConversationStore::pending_usage_status(&root) {
                    Err(StoreError::VersionChanged) if std::time::Instant::now() < deadline => {
                        // The background worker appended an acknowledgement during the read.
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    result => result?,
                };
                if pending["count"] == 0 {
                    return Ok(
                        json!({"pending":pending,"metadata":store.read_metadata(id)?.metadata}),
                    );
                }
                assert!(std::time::Instant::now() < deadline, "{pending}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let usage: RuntimeTurnUsage = serde_json::from_value(v["input"]["usage"].clone())
            .map_err(|_| StoreError::UsageInvalid)?;
        store.finish_runtime_usage(id, &usage, &v["input"]["attribution"])
    })();
    println!(
        "{}",
        match result {
            Ok(value) => json!({"ok":true,"value":value}),
            Err(e) => json!({"ok":false,"code":e.code()}),
        }
    );
}
