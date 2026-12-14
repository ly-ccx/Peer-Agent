//! Synthetic Item #108 mirror. Shapes, byte counts and recoverable input
//! prefixes come from the read-only incident report. Text and UUID suffixes
//! are deterministic fixture data.
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};

pub const AT: &str = "2026-12-02T00:00:00.000Z";
pub const INDEX_BYTES: usize = 91_287;
pub const BODY_BYTES: usize = 8_298_389;
pub const ROWS: usize = 335;
pub const CONVERSATION: &str = "e1d80744-422e-4d2c-946b-8d6286f06e36";
pub const TAIL_INPUT: &str = "633379f0-0000-4000-8000-000000000001";
pub const EXECUTED_INPUT: &str = "5703a84b-0000-4000-8000-000000000001";
pub const PENDING: [&str; 6] = [
    "fe25a344-0000-4000-8000-000000000001",
    "10000002-0000-4000-8000-000000000001",
    "10000003-0000-4000-8000-000000000001",
    "10000004-0000-4000-8000-000000000001",
    "10000005-0000-4000-8000-000000000001",
    "0a99d9f9-0000-4000-8000-000000000001",
];

fn write_exact_rows(path: &Path, mut rows: Vec<Value>, bytes: usize) {
    for row in &mut rows {
        row["fixturePadding"] = json!("");
    }
    let minimum = rows
        .iter()
        .map(|row| row.to_string().len() + 1)
        .sum::<usize>();
    let padding = bytes.checked_sub(minimum).unwrap();
    let count = rows.len();
    let mut file = fs::File::create(path).unwrap();
    for (index, row) in rows.iter_mut().enumerate() {
        row["fixturePadding"] =
            json!("x".repeat(padding / count + usize::from(index < padding % count)));
        writeln!(file, "{row}").unwrap();
    }
    assert_eq!(file.metadata().unwrap().len(), bytes as u64);
}

pub fn seed_conversation(root: &Path, id: &str, mut metadata: Value) {
    let directory = root.join("conversations");
    // Seed a cold legacy snapshot. Wave 2 events pin the previous index fingerprint.
    for path in [root.join("store-events/conversation"), directory.join(id)] {
        if path.try_exists().unwrap() {
            fs::remove_dir_all(path).unwrap();
        }
    }
    for name in [
        "store-index.sqlite",
        "store-index.sqlite-wal",
        "store-index.sqlite-shm",
    ] {
        let path = root.join(name);
        if path.try_exists().unwrap() {
            fs::remove_file(path).unwrap();
        }
    }
    fs::create_dir_all(&directory).unwrap();
    metadata["id"] = json!(id);
    metadata["contentRevision"] = json!(ROWS);
    metadata["messageCount"] = json!(ROWS);
    let mut index = vec![metadata];
    index.extend(
        (1..44).map(|i| json!({"id":format!("other-{i}"),"messageCount":0,"contentRevision":0})),
    );
    write_exact_rows(&directory.join("index.jsonl"), index, INDEX_BYTES);

    let mut rows = vec![
        json!({
            "id": "kxt-retained-user",
            "role": "user",
            "kind": "user_input",
            "content": "Fixture message retained by compaction.",
            "createdAt": AT
        }),
        json!({
            "id": format!("input-{EXECUTED_INPUT}"),
            "role": "user",
            "kind": "user_input",
            "inputId": EXECUTED_INPUT,
            "content": "Previously executed fixture input.",
            "createdAt": AT
        }),
    ];
    rows.extend((2..ROWS - 1).map(|i| {
        json!({
            "id": format!("turn-kxt-{i}"),
            "role": "assistant",
            "kind": "agent_turn",
            "content": "",
            "createdAt": AT
        })
    }));
    rows.push(json!({
        "id": format!("input-{TAIL_INPUT}"),
        "role": "user",
        "kind": "user_input",
        "inputId": TAIL_INPUT,
        "content": "Last fixture input before the fault.",
        "createdAt": AT
    }));
    assert_eq!(rows.len(), ROWS);
    write_exact_rows(&directory.join(format!("{id}.jsonl")), rows, BODY_BYTES);
}

#[allow(dead_code)]
pub fn seed_input_queue(root: &Path, workspace: &str) {
    let directory = root.join("project-runtime").join(workspace);
    fs::create_dir_all(&directory).unwrap();
    let completed: Vec<_> = (0..15).map(|i| format!("completed-fixture-{i}")).collect();
    let mut queue = fs::File::create(directory.join("input-queue.jsonl")).unwrap();
    for id in std::iter::once(EXECUTED_INPUT)
        .chain(std::iter::once(TAIL_INPUT))
        .chain(PENDING)
    {
        let row = json!({
            "inputId": id,
            "workspaceId": workspace,
            "surface": "desktop",
            "text": format!("Fixture input {id}"),
            "createdAt": AT
        });
        writeln!(queue, "{row}").unwrap();
    }
    let cursor = json!({"inputId":TAIL_INPUT,"executedInputId":EXECUTED_INPUT,"completedInputIds":completed,"consumedAt":AT});
    fs::write(directory.join("input-cursor.json"), cursor.to_string()).unwrap();
}
