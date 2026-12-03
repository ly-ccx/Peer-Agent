use super::*;
use crate::{InputQueue, SubmitInputRequest};
use proptest::prelude::*;

proptest! {
    #[test]
    #[ignore = "Nightly varies the first thread target and rejected replays"]
    fn property_nightly_input_id_bound_to_thread(
        id in "[a-z]{1,10}",
        text in "[a-z界🙂]{1,10}",
        matter_first in any::<bool>(),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let req = SubmitInputRequest {
            input_id: &id,
            workspace_id: "ws",
            text: &text,
            surface: "desktop",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let queue = InputQueue::new(dir.path());
        let matter =
            ConversationThreadTarget::Matter("00000000-0000-4000-8000-000000000001".into());
        let main = ConversationThreadTarget::MainChat;
        let (first, other) = if matter_first {
            (matter, main)
        } else {
            (main, matter)
        };
        queue.submit_input_target(&req, first.clone()).unwrap();
        let reopened = InputQueue::new(dir.path());
        let different = SubmitInputRequest {
            text: "second submission",
            ..req
        };
        let reply = reopened
            .submit_input_target(&different, first.clone())
            .unwrap();
        prop_assert_eq!(reply.thread_target, first);
        prop_assert_eq!(&reply.text, &text);
        prop_assert_eq!(
            reopened
                .submit_input_target(&different, other)
                .unwrap_err()
                .code,
            "INPUT_THREAD_CONFLICT"
        );
        prop_assert_eq!(reopened.list("ws").unwrap().len(), 1);
    }

    // H1/INV-04. A queue with one healthy destination and a saturated
    // neighbor must dispatch the healthy card once, including after reopen.
    #[test]
    #[ignore = "Nightly saturates an outbox destination"]
    fn property_nightly_outbox_fairness(
        backlog in 99usize..106,
        offset in 0usize..3,
    ) {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Delivery"))
            .unwrap();
        let service = MatterService::new(home.path());
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let doc = service
            .create_user(
                scope,
                "create",
                parse(json!({"title":"Test","goal":"G","doneMeans":"D"})).unwrap(),
            )
            .unwrap();
        let id = doc.receipt["matterId"].as_str().unwrap();
        let card_index = backlog - offset;
        service
            .store
            .write(scope, |tx| -> peer_store::matter::MatterStoreResult<()> {
                for i in 0..=backlog {
                    let key = format!("event-{i}");
                    tx.activity(
                        id,
                        &mut peer_store::matter::Activity {
                            activity_id: key.clone(),
                            seq: 0,
                            kind: "comment".into(),
                            actor_kind: "host".into(),
                            body: String::new(),
                            payload: json!({}),
                            operation_id: key.clone(),
                            created_at: "2026-12-04T00:00:00Z".into(),
                        },
                    )?;
                    let kind = if i == card_index {
                        "emit_delivery_light_card"
                    } else {
                        "memory_delivery_candidate"
                    };
                    tx.enqueue(
                        id,
                        &key,
                        kind,
                        &json!({"trust":"verified","deliveredAt":"2026-12-04T00:00:00Z"}),
                    )?;
                }
                Ok(())
            })
            .unwrap();
        std::fs::create_dir(home.path().join("project-runtime/memory-governance.sqlite")).unwrap();
        let card = format!("matter-delivery-event-{card_index}");
        for _ in 0..2 {
            MatterService::new(home.path())
                .pump(host.supervisor(), scope, main)
                .unwrap();
            let snapshot = host.conversations().read_execution_history(main).unwrap();
            prop_assert_eq!(
                snapshot
                    .history
                    .messages
                    .iter()
                    .filter(|row| row["id"] == card)
                    .count(),
                1
            );
        }
    }
}
