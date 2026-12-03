use super::*;
use proptest::prelude::*;

struct ApproveFirst {
    session: bool,
    prompts: usize,
}

impl PermissionInput for ApproveFirst {
    fn decide<'a>(
        &'a mut self,
        _: Value,
        _: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>> {
        self.prompts += 1;
        let reply = match (self.prompts, self.session) {
            (1, true) => LocalPermissionDecision::ApproveSession,
            (1, false) => LocalPermissionDecision::Approve,
            _ => LocalPermissionDecision::Unavailable,
        };
        Box::pin(async move { reply })
    }
}

proptest! {
    // D3. Observe actual writes through an ordinary local model/Host round trip.
    // Restore the fixture between turns so a second write is directly visible.
    #[test]
    #[ignore = "Nightly exercises two complete permission and Evidence cycles"]
    fn property_nightly_grant_matches_approved_operation(
        text in "[a-z]{1,7}",
        session in any::<bool>(),
        changed in any::<bool>(),
        revoked in any::<bool>(),
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let home = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let file = workspace.path().join("marker.txt");
            let args = |changed| json!({"path":"marker.txt","content":format!("{text}{}", if changed {"!"} else {""})});
            let (endpoint, served) = server(vec![
                tool_stream("write_file", args(false)), stream("text"),
                tool_stream("write_file", args(changed)), stream("text"),
            ]);
            let access = ConversationAccess::new(LocalAccessLevel::AskBeforeLocal);
            let runtime = NativeConversationRuntime::new(home.path(), access.clone());
            let model = model(endpoint);
            let mut input = ApproveFirst { session, prompts: 0 };
            let cancel = CancellationToken::new();
            let mut options = ConversationOptions {
                workspace: workspace.path(), conversation_id: None, resume_from: None, prompt: "Write the sample",
                image_paths: &[], provider_id: "fixture", mode: RuntimeMode::Chat, effort: "default",
                persist_model_selection: false, allowlist: None, max_turns:None,
            };
            let first = runtime.execute_interactive(&options,&model,&mut input,None,&cancel).await.unwrap();
            prop_assert_eq!(std::fs::read_to_string(&file).unwrap(),text.clone());
            std::fs::remove_file(&file).unwrap();
            if revoked {
                access.set(LocalAccessLevel::SessionLocal).unwrap();
                access.set(LocalAccessLevel::AskBeforeLocal).unwrap();
            }
            options.conversation_id = Some(&first.session_id);
            let second = runtime.execute_interactive(&options,&model,&mut input,None,&cancel).await.unwrap();
            let admitted = session && !changed && !revoked;
            prop_assert_eq!(file.exists(), admitted);
            prop_assert_eq!(input.prompts, if admitted {1} else {2});
            let history = ConversationStore::new(home.path()).read_committed(&second.session_id,None,8*1024*1024).unwrap().history;
            let last_grant = history.messages.iter().rev().find_map(|message| message["permissionGrants"].get(0)).unwrap();
            prop_assert_eq!(last_grant["granted"].as_bool(), Some(admitted));
            prop_assert_eq!(served.join().unwrap().len(),4);
            Ok(())
        })?;
    }
}
