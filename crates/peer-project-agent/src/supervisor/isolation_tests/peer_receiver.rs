use super::*;
use peer_runtime::{
    capability::CapabilityError,
    conversation_host::{ConversationEvent, ConversationOutput},
};

struct Observe<'a> {
    supervisor: &'a SessionSupervisor,
    plan: String,
    cancel: CancellationToken,
    seen: usize,
}

impl ConversationOutput for Observe<'_> {
    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CapabilityError>> + 'a>>
    {
        Box::pin(async move {
            let ConversationEvent::Started { conversation_id } = event else {
                return Ok(());
            };
            let plan = self.supervisor.read_plan(&self.plan).unwrap();
            let origin = &plan["delegationOrigin"];
            assert_eq!(origin["workerConversationId"], conversation_id);
            let execution = self
                .supervisor
                .conversations
                .read_conversation_execution(conversation_id)
                .unwrap()
                .unwrap();
            assert_eq!(
                execution.phase,
                peer_protocol::ConversationExecutionPhase::Active
            );
            assert!(execution.owner.complete());
            assert_eq!(execution.identity.conversation_id, conversation_id);
            assert!(!execution.identity.stream_id.is_empty());
            let episode = self
                .supervisor
                .followup_episode(origin["sessionId"].as_str().unwrap(), 0)
                .unwrap();
            assert_eq!(
                episode.peer_receiver(&self.supervisor.conversations),
                Some(execution.identity.clone())
            );
            let frozen = &origin["runtimeAdmission"]["identity"];
            assert_eq!(frozen["attemptId"], origin["initialAttemptId"]);
            assert_ne!(frozen["turnId"], execution.identity.stream_id);
            let (count, _) = self
                .supervisor
                .conversations
                .fold_committed(
                    conversation_id,
                    || 0usize,
                    |n, row, _| {
                        if row["role"] == "user" {
                            assert_eq!(row["runtimeIdentity"], *frozen);
                            *n += 1;
                        }
                        Ok(())
                    },
                )
                .unwrap();
            assert_eq!(count, 1);
            self.seen += 1;
            self.cancel.cancel();
            assert!(
                episode
                    .peer_receiver(&self.supervisor.conversations)
                    .is_none()
            );
            Err(CapabilityError("CANCELLED"))
        })
    }
}

#[tokio::test]
async fn peer_worker_owns_native_conversation_before_model_request() {
    run_original(false).await;
}

#[tokio::test]
async fn matter_worker_owns_native_conversation_before_model_request() {
    run_original(true).await;
}

async fn run_original(matter: bool) {
    let home = tempdir().unwrap();
    let root = home.path().join("isolated");
    let _catalog =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let f = Fixture::at_root(home, &root);
    let supervisor = f.host.supervisor();
    let (session, plan) = if matter {
        use crate::matter::{LiveDispatch, MatterService};
        let profile = supervisor.profiles.read_strict(&f.scope).unwrap().unwrap();
        let turn = LiveDispatch {
            scope: &f.scope,
            workspace: f.workspace.path(),
            conversation_id: profile.agent_conversation_id.as_deref().unwrap(),
            anchors: &[],
            holds_lease: f.host.holds_lease(&f.scope),
        };
        let opened = MatterService::new(&root)
            .dispatch_supervised(supervisor, &turn, &json!({
                "operationId":"dispatch","title":"Research","goal":"Verify native execution.",
                "doneMeans":["Observe the running conversation."],"specBody":"Specification.\n",
                "deliveryContract":"research_report","workspaceMode":"read_only","isolation":"none"
            })).unwrap();
        let session = opened["runId"].as_str().unwrap().to_owned();
        let plan = supervisor.find_plan_by_session(&f.scope, &session).unwrap();
        (session, plan["planId"].as_str().unwrap().to_owned())
    } else {
        let mut request = f.request("none", None, None);
        request.read_only = true;
        request.kind = "research".into();
        request.required_capabilities = vec!["local.file.read".into()];
        let session = supervisor.spawn_session(request, true).unwrap();
        (session.session_id, session.plan_id)
    };
    supervisor.promote_queued(&f.scope, true).unwrap();
    let cancel = CancellationToken::new();
    let mut output = Observe {
        supervisor,
        plan,
        cancel: cancel.clone(),
        seen: 0,
    };
    let result = f
        .host
        .run_promoted_session_with_output(
            &f.scope,
            &session,
            &mock_model("http://127.0.0.1:1"),
            None,
            &mut AutoAllowPermission,
            Some(&mut output),
            1,
            &cancel,
        )
        .await;
    assert_eq!(
        output.seen,
        1,
        "run error {:?}",
        result.err().map(|e| e.code)
    );
    assert!(cancel.is_cancelled());
}
