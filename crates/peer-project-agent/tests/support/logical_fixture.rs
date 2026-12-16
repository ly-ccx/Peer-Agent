use peer_project_agent::NativeProjectHost;
use serde_json::{Value, json};
/// Inspect private recorder facts in the isolated test home. These records
/// must never be discoverable through the public conversation projection.
pub fn seed_reply(
    host: &NativeProjectHost,
    workspace_id: &str,
    input: &str,
    text: &str,
    reply: Value,
) -> String {
    let turn = uuid::Uuid::new_v4().to_string();
    claim(host, workspace_id, input, text, &turn, |mut k, c| {
        let fence = c.fence;
        let logical = c.logical;
        let id = k.seal_foreground_reply(c, &reply).unwrap();
        k.finish_foreground_reply(
        c,
        &json!({"id":turn,"turnId":turn,"kind":"agent_turn","meta":{"diagnosticTiming":{"completedForPresence":true}}}),
        &[],
    )
    .unwrap();
        while k
            .commit_next_timeline_item(fence, logical)
            .unwrap()
            .is_some()
        {}
        id
    })
}
pub fn claim<T>(
    host: &NativeProjectHost,
    workspace_id: &str,
    input: &str,
    text: &str,
    turn: &str,
    use_claim: impl FnOnce(
        peer_store::matter::v10::MatterKernelV10,
        peer_store::matter::v10::ForegroundExecution,
    ) -> T,
) -> T {
    use peer_store::matter::v10 as db;
    let profile = host.profiles().read(workspace_id).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    host.ensure_lease(workspace_id).unwrap();
    host.submit_user_input(workspace_id, input, text, None)
        .unwrap();
    let mut k = db::MatterKernelV10::open_live(host.data_home()).unwrap();
    let writer = k.workspace_writer_state(workspace_id).unwrap().unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let fence = db::Fence {
        workspace: workspace_id,
        owner: host.host_id(),
        generation: writer.generation,
        now,
    };
    let a = k
        .claim_next_due_input(
            db::Operation {
                fence,
                key: &format!("claim-{input}"),
            },
            &logical,
            now + 120000,
        )
        .unwrap()
        .unwrap();
    assert_eq!(a.input_id, input);

    k.transition_attempt(
        db::Operation {
            fence,
            key: &format!("run-{input}"),
        },
        &a.attempt_id,
        a.version,
        db::Transition::Running(turn),
    )
    .unwrap();
    let c = db::ForegroundExecution {
        fence,
        bot: profile.registration_id.as_deref().unwrap(),
        logical: &logical,
        generation: k
            .foreground_head(
                workspace_id,
                profile.registration_id.as_deref().unwrap(),
                &logical,
            )
            .unwrap()
            .generation,
        attempt: &a.attempt_id,
        turn: turn,
        lease_generation: a.lease_generation,
    };
    use_claim(k, c)
}
pub fn admitted_anchor(home: &std::path::Path, logical: &str, input: &str) -> String {
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.query_row(
        "SELECT input_ref FROM input_admissions WHERE logical_conversation_id=? AND input_id=?",
        [logical, input],
        |r| r.get(0),
    )
    .unwrap()
}
pub fn private_records(home: &std::path::Path, logical: &str) -> Vec<Value> {
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut stmt=db.prepare("SELECT record_json FROM foreground_execution_records WHERE logical_conversation_id=? AND record_json IS NOT NULL ORDER BY rowid").unwrap();
    stmt.query_map([logical], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|s| serde_json::from_str(&s.unwrap()).unwrap())
        .collect()
}
