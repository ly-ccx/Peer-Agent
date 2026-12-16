use serde_json::json;
pub(crate) fn seed_active_run(
    home: &std::path::Path,
    scope: &str,
    thread: &str,
    session: &str,
    plan: &str,
) {
    use peer_store::matter::{MatterStore, MatterStoreResult, MatterVersions};
    MatterStore::new(home).write(scope, |tx| -> MatterStoreResult<()> {
        let mut doc = tx.get(thread)?;
        let versions = MatterVersions { revision: doc["revision"].as_u64().unwrap(), brief_revision: Some(1) };
        doc["activeRunId"] = json!(session);
        doc["status"] = json!("waiting");
        doc["waiting"] = json!({"reason":"Waiting for the linked Worker to resume","source":{"kind":"worker_coordination","ref":session}});
        tx.replace(thread, versions, &doc)?;
        tx.link_run(thread, session, 0, &json!({
            "workspaceId":scope,"sessionId":session,"planId":plan,"state":"waiting",
            "hostStatus":"waiting_agent","followUpEpoch":0,"role":"worker","briefRevision":1,"executionMode":"write","git":{"isolation":"worktree"}
        }))?;
        Ok(())
    }).unwrap();
}
