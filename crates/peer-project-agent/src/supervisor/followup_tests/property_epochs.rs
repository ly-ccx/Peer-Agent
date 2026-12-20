use super::*;
use proptest::prelude::*;

#[test]
fn property_io_late_steer_preserves_both_repository_cursors() {
    let home = tempdir().unwrap();
    let repos = [tempdir().unwrap(), tempdir().unwrap()];
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let supervisor = host.supervisor();
    let sessions = repos.each_ref().map(|repo| {
        let (entry, profile) = host.bind_workspace(repo.path(), Some("Worker")).unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        let child = spawn_autonomy_fixture(
            &host,
            &entry.workspace_id,
            &profile.agent_conversation_id.unwrap(),
            repo.path(),
        );
        (entry.workspace_id, child)
    });
    let cursors = [11, 23];
    for (repo, (_, child)) in sessions.iter().enumerate() {
        let mut plan = supervisor.read_plan(&child.plan_id).unwrap();
        plan["delegationOrigin"]["followUpEpoch"] = json!(2);
        plan["delegationOrigin"]["pendingSteerSeq"] = json!(cursors[repo]);
        supervisor.save_plan_json(&plan).unwrap();
    }
    proptest!(|(repo in 0usize..2, expired in 0u64..2, text in "[a-z]{1,12}")| {
        let (workspace_id, child) = &sessions[repo];
        let late = supervisor
            .message_session_full(crate::MessageSessionRequest {
                workspace_id,
                session_id: &child.session_id,
                text: &text,
                intent: "amend",
                expected_epoch: Some(expired),
                anchor_message_ids: vec![],
                worker_model_selection: None,
                holds_lease: true,
            })
            .unwrap_err();
        prop_assert_eq!(late.code, "follow_up_claimed");
        for (index, (_, worker)) in sessions.iter().enumerate() {
            let plan = supervisor.read_plan(&worker.plan_id).unwrap();
            prop_assert_eq!(
                &plan["delegationOrigin"]["pendingSteerSeq"],
                &json!(cursors[index])
            );
            prop_assert_eq!(&plan["delegationOrigin"]["followUpEpoch"], &json!(2));
        }
    });
}
