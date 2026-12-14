//! Append synthetic messages through the real store's execution fence and segment writer.
use peer_store::ConversationStore;
use serde_json::Value;
use std::path::Path;

fn main() {
    let request: Value = serde_json::from_reader(std::io::stdin()).unwrap();
    let home = Path::new(request["home"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert!(home.starts_with(std::env::temp_dir().canonicalize().unwrap()));
    assert!(
        home.ends_with("data")
            && home
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("peer-bot-shell-smoke-")
    );
    let message = &request["message"];
    if let Err(error) = ConversationStore::new(home).append_message_idempotent(
        request["id"].as_str().unwrap(),
        message,
        message["at"].as_str().unwrap(),
        None,
    ) {
        println!("{}", error.code());
        std::process::exit(1);
    }
}
