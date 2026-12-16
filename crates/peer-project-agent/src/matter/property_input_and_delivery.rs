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
        super::host::assert_delivery_fairness(backlog,backlog-offset);
    }
}
