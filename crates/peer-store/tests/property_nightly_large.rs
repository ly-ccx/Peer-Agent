#![forbid(unsafe_code)]

use peer_store::ConversationStore;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{fs, io::Write};

proptest! {
    // B2. Construct complete tool groups. When the crop bisects a group,
    // the retained result needs its own later-than-marker assistant.
    #[test]
    #[ignore = "Nightly exercises the full execution window"]
    fn property_nightly_retained_tool_window(
        extra in 1usize..30,
        marker in any::<bool>(),
        retained_index in 0usize..4,
    ) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("conversations");
        fs::create_dir(&dir).unwrap();
        let total = 4096 + extra + 12;
        let roles = ["user", "assistant", "tool"];
        let mut rows: Vec<Value> = (0..total)
            .map(|i| json!({"id":format!("r{i}"),"role":roles[i%3],"content":"界"}))
            .collect();
        let retained = retained_index * 3 + 1;
        if marker {
            rows[12] = json!({"id":"marker","role":"user","_compaction":{"summary":"continuity","historySelection":{"version":1,"compactionEpoch":1,"retainedMessageIds":[format!("r{retained}")]}}});
        }
        let body = dir.join("chat.jsonl");
        let mut writer = std::io::BufWriter::new(fs::File::create(&body).unwrap());
        for row in &rows {
            writeln!(writer, "{row}").unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        fs::write(
            dir.join("index.jsonl"),
            format!(
                "{}\n",
                json!({"id":"chat","contentRevision":total,"messageCount":total})
            ),
        )
        .unwrap();
        let prefix = if marker {
            vec![rows[retained].clone(), rows[12].clone()]
        } else {
            vec![]
        };
        let start = total - (4096 - prefix.len());
        let mut expected = prefix;
        expected.extend(
            rows[start..]
                .iter()
                .enumerate()
                .filter(|(i, r)| !(i == &0 && r["role"] == "tool"))
                .map(|(_, r)| r.clone()),
        );
        let observed = ConversationStore::new(root.path())
            .read_execution_history("chat")
            .unwrap();
        prop_assert_eq!(observed.history.messages, expected);
    }
}

proptest! {
    // Independently size the LF-framed pair, or count the three fixed JSON
    // values (object, ID string, array) and its numeric leaves.
    #[test]
    #[ignore = "Nightly exercises the real 8 MiB and 65,536-node boundaries"]
    fn property_nightly_execution_byte_and_node_edges(
        byte_window in any::<bool>(),
        delta in -1isize..=1,
        split in 0usize..512,
    ) {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("conversations");
        fs::create_dir(&directory).unwrap();
        let body = directory.join("chat.jsonl");
        let store = ConversationStore::new(root.path());
        let rows = if byte_window { 2 } else { 1 };
        fs::write(
            directory.join("index.jsonl"),
            format!(
                "{}\n",
                json!({"id":"chat","contentRevision":rows,"messageCount":rows})
            ),
        )
        .unwrap();
        if byte_window {
            let limit = 8 * 1024 * 1024 - 2usize;
            let encode = |id, size| {
                format!(
                    "{}\n",
                    json!({"id":id,"role":"user","content":"x".repeat(size)})
                )
            };
            let first = encode("a", 4 * 1024 * 1024 + split);
            let rest = limit.saturating_add_signed(delta) - first.len() - encode("b", 0).len();
            let second = encode("b", rest);
            fs::write(&body, [first, second].concat()).unwrap();
            let history = store.read_execution_history("chat").unwrap().history;
            let ids: Vec<_> = history
                .messages
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect();
            let expected = if delta > 0 {
                &["b"][..]
            } else {
                &["a", "b"][..]
            };
            prop_assert_eq!(ids, expected);
        } else {
            let leaves = 65_536usize.saturating_add_signed(delta) - 3;
            let line = format!(
                "{{\"id\":\"n\",\"values\":[{}0]}}\n",
                "0,".repeat(leaves - 1)
            );
            fs::write(&body, &line).unwrap();
            let result = store.read_execution_history("chat");
            if delta > 0 {
                prop_assert!(matches!(result, Err(peer_store::StoreError::HistoryLimit)));
            } else {
                let history = result.unwrap().history;
                prop_assert_eq!(
                    history.messages[0]["values"].as_array().unwrap().len(),
                    leaves
                );
            }
            prop_assert!(fs::read(&body).unwrap() == line.as_bytes());
        }
    }
}
