// Read immutable terminal facts directly. Never wait for the asynchronous pump in execution tests.
pub fn pending_rows(home: &std::path::Path) -> String {
    let mut rows = Vec::new();
    for file in std::fs::read_dir(home.join("conversations/.usage-ready")).unwrap() {
        let path = file.unwrap().path();
        if !path.extension().is_some_and(|ext| ext == "json") {
            continue;
        }
        let event: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(event["kind"], "ready");
        assert_eq!(event["turn_id"], event["ledger_row"]["id"]);
        assert_eq!(
            event["conversation_id"],
            event["ledger_row"]["conversationId"]
        );
        rows.push(event["ledger_row"].to_string());
    }
    rows.sort();
    rows.join("\n")
}
