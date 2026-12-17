use super::*;
use peer_protocol::project_matter::WorkerCheckoutFailure as Failure;
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use peer_store::matter::{MatterStore, MatterStoreError};

impl NativeConversationRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn verify_external_worker_checkout(
        &self,
        options: &DirectTurnOptions<'_>,
        workspace: &Path,
        session: &Value,
        bot: &Value,
        identity: &RuntimeFrozenIdentity,
        workspace_id: &str,
        matter_id: Option<&str>,
    ) -> Result<(), Failure> {
        let canonical_home = self
            .home
            .canonicalize()
            .map_err(|_| Failure::WorktreeRootUnmanaged)?;
        let registered = canonical_workspace(bot).ok_or(Failure::ScopeMismatch)?;
        if let Some(expected_worktree_id) = identity.worktree_id.as_deref() {
            let managed = canonical_home.join("goal-plans/worktrees");
            if workspace == managed || !workspace.starts_with(&managed) {
                return Err(Failure::WorktreeRootUnmanaged);
            }
            if !workspace
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
            {
                return Err(Failure::WorktreeGitMissing);
            }
            let (dev, ino) = peer_store::path_dev_ino(workspace)
                .map_err(|_| Failure::WorktreeIdentityMismatch)?;
            if expected_worktree_id != format!("{dev:x}-{ino:x}") {
                return Err(Failure::WorktreeIdentityMismatch);
            }
        } else {
            let canonical_ws = workspace
                .canonicalize()
                .map_err(|_| Failure::ScopeMismatch)?;
            if !canonical_ws.is_dir() || canonical_ws != registered {
                return Err(Failure::ScopeMismatch);
            }
            if canonical_ws.starts_with(&canonical_home)
                && canonical_ws != canonical_home.join("global-workspace")
            {
                return Err(Failure::WorktreeRootUnmanaged);
            }
        }

        let contract = self
            .delegated_contract
            .as_ref()
            .ok_or(Failure::ScopeMismatch)?;
        if identity.attempt_id != options.turn_id
            || workspace_id != options.workspace_id
            || session["role"] != "work_session"
            || session["workspaceId"] != workspace_id
            || canonical_workspace(session).as_ref() != Some(&registered)
            || contract.session_id != options.conversation_id
            || contract.plan_id.as_deref() != Some(identity.run_id.as_str())
            || contract.matter_id.as_deref() != matter_id
        {
            return Err(Failure::ScopeMismatch);
        }
        self.verify_worker_dispatch_parent(workspace_id, session, bot, contract)?;
        self.delegated_write_scope
            .as_ref()
            .ok_or(Failure::ScopeMismatch)?
            .check_workspace(workspace)
            .map_err(|_| Failure::ScopeMismatch)
    }

    fn verify_worker_dispatch_parent(
        &self,
        workspace: &str,
        session: &Value,
        bot: &Value,
        contract: &DelegatedTaskContract,
    ) -> Result<(), Failure> {
        let parent = session["parentConversationId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(Failure::ParentConversationMissing)?;
        if let Some(matter) = contract.matter_id.as_deref() {
            let p = self
                .worker_launch
                .as_ref()
                .ok_or(Failure::MatterBindingMismatch)?;
            if parent != p.logical
                || (bot["registrationId"].is_string()
                    && (bot["registrationId"] != p.bot || bot["id"] != p.logical))
            {
                return Err(Failure::ParentConversationOwnerMismatch);
            }
            if p.workspace != workspace
                || p.matter != matter
                || p.session != contract.session_id
                || p.epoch != contract.follow_up_epoch
                || Some(p.plan.as_str()) != contract.plan_id.as_deref()
            {
                return Err(Failure::MatterBindingMismatch);
            }
            return MatterStore::new(&self.home)
                .read(workspace, |read| {
                    read.ok_or(MatterStoreError::NotFound)?
                        .verify_worker_launch(p)
                })
                .map_err(|_| Failure::MatterBindingMismatch);
        }
        let root = bot["id"].as_str().ok_or(Failure::ScopeMismatch)?;
        if bot["registrationId"].is_string() && parent == root {
            let plan = contract.plan_id.as_deref().ok_or(Failure::ScopeMismatch)?;
            if session["id"] != contract.session_id
                || session["workspaceId"] != workspace
                || session["role"] != "work_session"
            {
                return Err(Failure::ScopeMismatch);
            }
            let verifier = |phase: &Value, runner: &Value| {
                contract.read_only
                    && phase == "verifying"
                    && runner["verifierRuns"]
                        .as_array()
                        .and_then(|v| v.last())
                        .is_some_and(|r| r["verifierRunId"] == contract.session_id)
            };
            if plan.starts_with("plan-matter-") {
                // A delegated verifier has its own read-only session. It is never
                // the authorized Worker itself and cannot claim its lease.
                let entries = MatterStore::new(&self.home)
                    .worker_inventory(Some(plan))
                    .map_err(|_| Failure::MatterBindingMismatch)?;
                if let [row] = entries.as_slice()
                    && row["workspaceId"] == workspace
                    && row["state"] == "committed"
                    && row["epoch"] == contract.follow_up_epoch
                    && row["resume"]["parentConversationId"] == parent
                    && (verifier(&row["progress"]["phase"], &row["progress"]["runner"])
                        || (contract.read_only
                            && MatterStore::new(&self.home)
                                .read(workspace, |r| {
                                    r.ok_or(MatterStoreError::NotFound)?
                                        .active_review(plan, &contract.session_id)
                                })
                                .unwrap_or(false)))
                {
                    return Ok(());
                }
                return Err(Failure::MatterBindingMismatch);
            }
            let snapshot = peer_store::GoalStore::new(&self.home)
                .read_plan_snapshot(plan)
                .map_err(|_| Failure::ParentConversationUntrusted)?
                .ok_or(Failure::ParentConversationMissing)?;
            let o = &snapshot["delegationOrigin"];
            if o["workspaceId"] == workspace
                && o["parentConversationId"] == parent
                && o["matterId"].is_null()
                && o["followUpEpoch"].as_u64().unwrap_or_default() == contract.follow_up_epoch
                && ((o["sessionId"] == contract.session_id
                    && snapshot["conversationId"] == contract.session_id
                    && o["readOnly"].as_bool() == Some(contract.read_only))
                    || verifier(&o["phase"], &snapshot["runner"]))
            {
                return Ok(());
            }
            return Err(Failure::ParentConversationOwnerMismatch);
        }
        let root = bot["registrationLocator"].as_str().unwrap_or(root);
        let parents = ConversationStore::new(&self.home);
        let parent_meta;
        let metadata = if parent == root && bot["registrationId"].is_null() {
            bot
        } else {
            parent_meta = parents
                .read_metadata(parent)
                .map_err(|_| Failure::ParentConversationUntrusted)?
                .metadata
                .ok_or(Failure::ParentConversationMissing)?;
            &parent_meta
        };
        if metadata["id"] != parent || metadata["workspaceId"] != workspace {
            return Err(Failure::ParentConversationOwnerMismatch);
        }
        if peer_store::is_project_direct_conversation(metadata, workspace, root) {
            if canonical_workspace(metadata) == canonical_workspace(bot) {
                return Ok(());
            }
            return Err(Failure::ScopeMismatch);
        }
        if metadata["role"] == "matter_thread" {
            return Err(if metadata["parentConversationId"] != root {
                Failure::ParentConversationOwnerMismatch
            } else {
                Failure::MatterBindingMismatch
            });
        }
        if metadata["role"] == "project_agent"
            && (!metadata["directConversationRoot"].is_null()
                && metadata["directConversationRoot"] != root)
        {
            return Err(Failure::ParentConversationOwnerMismatch);
        }
        Err(Failure::ParentConversationUntrusted)
    }
}

fn canonical_workspace(metadata: &Value) -> Option<PathBuf> {
    std::fs::canonicalize(metadata["workspacePath"].as_str()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
    use peer_store::NewProjectConversation;
    use std::fs;

    const WS: &str = "scope";
    const AT: &str = "2026-12-11T00:00:00Z";

    struct CheckoutFixture {
        home: tempfile::TempDir,
        tree: PathBuf,
        primary: PathBuf,
        bot: Value,
        store: ConversationStore,
        identity: RuntimeFrozenIdentity,
    }

    impl CheckoutFixture {
        fn new(kind: RuntimeKind) -> Self {
            let home = tempfile::tempdir().unwrap();
            let primary = home.path().join("primary");
            let tree = home.path().join("goal-plans/worktrees/tree");
            fs::create_dir_all(&primary).unwrap();
            fs::create_dir_all(&tree).unwrap();
            fs::write(tree.join(".git"), "gitdir: fixture\n").unwrap();
            let tree = tree.canonicalize().unwrap();
            let store = ConversationStore::new(home.path());
            let bot = store
                .create_project_conversation(
                    &NewProjectConversation {
                        id: Some("root"),
                        title: "Bot",
                        workspace_id: WS,
                        workspace_path: primary.to_str(),
                        role: "project_agent",
                        parent_conversation_id: None,
                        mode: "chat",
                        created_at: AT,
                    },
                    None,
                    None,
                )
                .unwrap();
            let (dev, ino) = peer_store::path_dev_ino(&tree).unwrap();
            let identity: RuntimeFrozenIdentity = serde_json::from_value(json!({
                "runRuntimeKind": kind, "runtimeInstanceId": "fixture", "runId":"plan",
                "turnId":"attempt", "attemptId":"attempt", "worktreeId":format!("{dev:x}-{ino:x}"),
            }))
            .unwrap();
            Self {
                home,
                tree,
                primary,
                bot,
                store,
                identity,
            }
        }

        fn conversation(&self, id: &str, workspace: &str, role: &str, parent: Option<&str>) {
            let input = NewProjectConversation {
                id: Some(id),
                title: id,
                workspace_id: workspace,
                workspace_path: self.primary.to_str(),
                role,
                parent_conversation_id: parent,
                mode: "project_agent",
                created_at: AT,
            };
            if matches!(id, "handoff" | "forged-root") {
                let candidate: RuntimeBinding =
                    serde_json::from_value(json!({"kind":"acp"})).unwrap();
                self.store
                    .create_direct_conversation(&input, "root", &candidate, None)
                    .unwrap();
            } else {
                self.store
                    .create_project_conversation(&input, None, None)
                    .unwrap();
            }
        }

        fn check(
            &self,
            parent: Option<&str>,
            matter: Option<&str>,
            root: &Path,
            identity: &RuntimeFrozenIdentity,
            scope: &str,
        ) -> Result<(), Failure> {
            let runtime = NativeConversationRuntime::new(
                self.home.path(),
                ConversationAccess::new(LocalAccessLevel::FullLocal),
            )
            .with_delegated_contract(DelegatedTaskContract {
                session_id: "session".into(),
                plan_id: Some("plan".into()),
                matter_id: matter.map(str::to_owned),
                ..Default::default()
            })
            .with_verified_delivery_scope(&self.tree, "plan")
            .unwrap();
            runtime.verify_external_worker_checkout(
                &DirectTurnOptions {
                    workspace_id: scope,
                    workspace: root,
                    conversation_id: "session",
                    turn_id: "attempt",
                    host_epoch: "host",
                    holds_lease: &|| true,
                    allowlist: &[],
                },
                root,
                &json!({"role":"work_session", "workspaceId":scope,
                    "workspacePath":self.primary, "parentConversationId":parent}),
                &self.bot,
                identity,
                WS,
                matter,
            )
        }
    }

    #[test]
    fn logical_worker_and_verifier_require_the_exact_plan_and_epoch() {
        let f = CheckoutFixture::new(RuntimeKind::Acp);
        let runtime = NativeConversationRuntime::new(
            f.home.path(),
            ConversationAccess::new(LocalAccessLevel::FullLocal),
        );
        let bot = json!({"id":"logical","registrationId":"registered","workspaceId":WS});
        let mut plan = json!({"planId":"plan","conversationId":"worker","status":"running","delegationOrigin":{
            "workspaceId":WS,"parentConversationId":"logical","sessionId":"worker","readOnly":true,
            "followUpEpoch":2,"phase":"running"}});
        let publish = |p: &Value| {
            fs::write(f.home.path().join("goal-plans/plan.json"), p.to_string()).unwrap()
        };
        let check = |id: &str, epoch: u64, read_only: bool| {
            runtime.verify_worker_dispatch_parent(WS,
            &json!({"id":id,"workspaceId":WS,"role":"work_session","parentConversationId":"logical"}),
            &bot,&DelegatedTaskContract{session_id:id.into(),plan_id:Some("plan".into()),follow_up_epoch:epoch,read_only,..Default::default()})
        };
        publish(&plan);
        assert_eq!(check("worker", 2, true), Ok(()));
        assert!(check("worker", 3, true).is_err());
        assert!(check("worker", 2, false).is_err());
        assert!(check("other", 2, true).is_err());
        plan["runner"] =
            json!({"verifierRuns":[{"verifierRunId":"old"},{"verifierRunId":"current"}]});
        plan["delegationOrigin"]["phase"] = json!("verifying");
        publish(&plan);
        assert_eq!(check("current", 2, true), Ok(()));
        assert!(check("current", 2, false).is_err());
        assert!(check("old", 2, true).is_err());
        plan["delegationOrigin"]["parentConversationId"] = json!("other");
        publish(&plan);
        assert!(check("current", 2, true).is_err());
    }

    #[test]
    fn trusted_worker_dispatch_sources_and_checkout_failures_are_precise() {
        for kind in [
            RuntimeKind::Acp,
            RuntimeKind::Codex,
            RuntimeKind::ClaudeCode,
        ] {
            let f = CheckoutFixture::new(kind);
            f.conversation("handoff", WS, "project_agent", None);
            f.conversation("other-bot", WS, "project_agent", None);
            f.conversation("foreign", "other-scope", "project_agent", None);
            f.conversation("bad-role", WS, "matter_thread", Some("other-bot"));
            f.conversation("forged-root", WS, "group_speaker", None);
            f.conversation("matter-thread", WS, "matter_thread", Some("root"));
            let check = |parent, matter| f.check(parent, matter, &f.tree, &f.identity, WS);
            assert_eq!(check(Some("root"), None), Ok(()));
            assert_eq!(check(Some("handoff"), None), Ok(()));
            assert_eq!(
                check(Some("forged-root"), None),
                Err(Failure::ParentConversationUntrusted)
            );
            assert_eq!(
                check(Some("missing"), None),
                Err(Failure::ParentConversationMissing)
            );
            assert_eq!(check(None, None), Err(Failure::ParentConversationMissing));
            assert_eq!(
                check(Some("other-bot"), None),
                Err(Failure::ParentConversationUntrusted)
            );
            assert_eq!(
                check(Some("foreign"), None),
                Err(Failure::ParentConversationOwnerMismatch)
            );
            assert_eq!(
                check(Some("bad-role"), None),
                Err(Failure::ParentConversationOwnerMismatch)
            );
            assert_eq!(
                check(Some("matter-thread"), None),
                Err(Failure::MatterBindingMismatch)
            );
            for parent in ["root", "handoff", "matter-thread", "missing"] {
                assert_eq!(
                    check(Some(parent), Some("matter-thread")),
                    Err(Failure::MatterBindingMismatch)
                );
            }
            assert_eq!(
                f.check(Some("root"), None, &f.primary, &f.identity, WS),
                Err(Failure::WorktreeRootUnmanaged)
            );
            assert_eq!(
                f.check(Some("root"), None, &f.tree, &f.identity, "other-scope"),
                Err(Failure::ScopeMismatch)
            );
            let mut stale = f.identity.clone();
            stale.worktree_id = Some("stale".into());
            let failure = f
                .check(Some("root"), None, &f.tree, &stale, WS)
                .unwrap_err();
            assert_eq!(failure, Failure::WorktreeIdentityMismatch);
            assert_eq!(
                HostError::from(DirectTurnStartError::from(failure)).0,
                Failure::CODE
            );
            fs::remove_file(f.tree.join(".git")).unwrap();
            assert_eq!(check(Some("root"), None), Err(Failure::WorktreeGitMissing));
        }
    }
}
