//! Device-wide admission for delegated writes and project-turn effects.
use super::*;
use crate::{
    capability::ProviderPermission,
    providers::{EffectOutcome, PreparedEffect},
};
use peer_protocol::{ExecutionResourceOwner, ExecutionResourceScope};
use peer_store::{ExecutionResourceStore, OwnedResourceClaim, ResourceAcquire};

#[derive(Default)]
pub(super) struct Claims {
    worker: Option<ScopedClaim>,
    tools: BTreeMap<String, ScopedClaim>,
}
struct ScopedClaim {
    store: ExecutionResourceStore,
    token: OwnedResourceClaim,
    retained_on_drop: bool,
    live_connection: bool,
    closed: bool,
}
impl ScopedClaim {
    fn new(store: ExecutionResourceStore, token: OwnedResourceClaim) -> Self {
        Self {
            store,
            token,
            retained_on_drop: false,
            live_connection: false,
            closed: false,
        }
    }
    fn admit(&self) -> Result<(), HostError> {
        self.store.admit_owned(&self.token)?;
        Ok(())
    }
    fn finish(mut self) -> Result<(), HostError> {
        self.store.finish_owned(&self.token, &now())?;
        self.closed = true;
        Ok(())
    }
}
impl Drop for ScopedClaim {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        // A dead turn must not become a reconciling row. Retain only when an
        // external process may still be writing; the next liveness check
        // releases that row once the process is gone.
        if self.retained_on_drop {
            let _ = self.store.retain_owned_unknown(&self.token, &now());
        } else {
            let _ = self.store.finish_owned(&self.token, &now());
        }
    }
}

impl Drop for Claims {
    fn drop(&mut self) {
        // Tool claims first. The worker checkout can then finish even if a
        // tool had to stay retained for a live child.
        self.tools.clear();
        self.worker.take();
    }
}

impl Host<'_> {
    pub(super) fn managed_worker(&self) -> bool {
        matches!(
            self.surface,
            ExecutionSurface::DelegatedWork | ExecutionSurface::DirectTurn
        ) && self.delegated_contract.is_some()
            && self.access.follows_bot()
    }

    pub(super) fn tool_admission(
        &self,
    ) -> Result<Option<peer_protocol::ConversationToolAdmission>, HostError> {
        if self.surface != ExecutionSurface::DirectTurn && self.claims.worker.is_none() {
            return Ok(None);
        }
        let bot = self
            .access
            .bot_principal()?
            .ok_or(HostError("access_policy_bot_required"))?;
        let revision = self.access.snapshot()?.1;
        let credential_revision = self
            .credentials
            .normalized_conversation(&self.identity)
            .map_err(HostError)?
            .ok_or(HostError("execution_identity_invalid"))?;
        Ok(Some(peer_protocol::ConversationToolAdmission {
            workspace_id: bot.workspace_id,
            bot_conversation_id: bot.conversation_id,
            host_epoch: self.run.owner().host_id.clone(),
            policy_revision: self
                .access
                .policy_revision(&self.identity.stream_id, revision)?,
            projection_id: self.projection.id().into(),
            credential_revision,
        }))
    }

    fn is_managed_worktree_checkout(&self) -> bool {
        let Ok(worktrees_root) = self.home.join("goal-plans/worktrees").canonicalize() else {
            return false;
        };
        let Ok(ws) = self.workspace.canonicalize() else {
            return false;
        };
        ws.starts_with(&worktrees_root) && ws != worktrees_root
    }

    pub(super) fn reserve_worker_checkout(&mut self) -> Result<(), HostError> {
        if !self.managed_worker()
            || (self
                .delegated_contract
                .as_ref()
                .is_some_and(|contract| contract.read_only)
                && !self.is_managed_worktree_checkout())
        {
            return Ok(());
        }
        let Some(bot) = self.access.bot_principal()? else {
            return Ok(());
        };
        self.authority()?;
        let owner = ExecutionResourceOwner::NativeWorker {
            workspace_id: bot.workspace_id,
            execution: self.identity.clone(),
            tool_call_id: None,
            host_epoch: self.run.owner().host_id.clone(),
        };
        let scope = self.checkout_scope_for(&self.workspace)?;
        let mut store = ExecutionResourceStore::open_or_initialize(&self.home)?;
        match store.acquire_owned(owner, &[scope], None, &now())? {
            ResourceAcquire::Acquired(token) => {
                self.claims.worker = Some(ScopedClaim::new(store, token));
                Ok(())
            }
            ResourceAcquire::Blocked(_) => Err(HostError("execution_resource_waiting")),
        }
    }

    pub(super) fn codex_checkout(
        &self,
        identity: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
        primary: Option<&Path>,
    ) -> Result<crate::harness::WorkerCheckout, &'static str> {
        use crate::harness::WorkerCheckout;
        let error = "runtime_checkout_unverified";
        self.authority().map_err(|_| error)?;
        let token = self.claims.worker.as_ref().ok_or(error)?.token.clone();
        let lease = &self.run.owner().host_id;
        if identity.worktree_id.is_some() {
            WorkerCheckout::bind(
                &self.home,
                &self.workspace,
                primary.ok_or(error)?,
                identity,
                token,
                lease,
            )
        } else {
            // begin_external_worker_turn has already verified this root against the registration.
            if self
                .git_common_dir_for(&self.workspace)
                .map_err(|_| error)?
                .is_some()
            {
                return Err(error);
            }
            WorkerCheckout::bind_in_place(
                &self.home,
                &self.workspace,
                &self.workspace,
                identity,
                Some(token),
                lease,
                false,
            )
        }
    }
    pub(super) fn admit_worker_checkout(&self) -> Result<(), HostError> {
        if let Some(worker) = &self.claims.worker {
            worker.admit()?;
        }
        Ok(())
    }

    pub(super) fn retain_worker_checkout_on_drop(&mut self) {
        if let Some(worker) = &mut self.claims.worker {
            worker.retained_on_drop = true;
        }
    }

    pub(super) fn release_worker_checkout(&mut self) -> Result<(), HostError> {
        if !self.claims.tools.is_empty() {
            let run = self
                .store
                .read_conversation_execution(&self.identity.conversation_id)?
                .ok_or(HostError("conversation_execution_changed"))?;
            for (call, mut claim) in std::mem::take(&mut self.claims.tools) {
                let pending = run
                    .pending_tools
                    .iter()
                    .any(|pending| pending.tool_call_id == call);
                let live_external = claim.live_connection
                    || run.handles.iter().any(|handle| {
                        handle["toolCallId"] == call
                            && handle["state"] != "ended"
                            && !handle["state"].is_null()
                    });
                if pending && live_external {
                    claim.retained_on_drop = true;
                    drop(claim);
                } else {
                    claim.finish()?;
                }
            }
        }
        if let Some(worker) = self.claims.worker.take() {
            worker.finish()?;
        }
        Ok(())
    }

    pub(super) fn admit_tool_resources(&self, call: &str) -> Result<(), HostError> {
        let claim = self.claims.tools.get(call);
        if self.claims.worker.is_some() || claim.is_some() {
            self.check_delegated_action_gate()?;
            self.admit_worker_checkout()?;
            if let Some(claim) = claim {
                claim.admit()?;
            }
        }
        Ok(())
    }

    fn claim_owner(&self, call: &str) -> Result<Option<ExecutionResourceOwner>, HostError> {
        let Some(bot) = self.access.bot_principal()? else {
            return Ok(None);
        };
        let host_epoch = self.run.owner().host_id.clone();
        if self.surface == ExecutionSurface::DirectTurn && !self.managed_worker() {
            return Ok(Some(ExecutionResourceOwner::DirectTurn {
                workspace_id: bot.workspace_id,
                conversation_id: self.identity.conversation_id.clone(),
                turn_id: self.identity.stream_id.clone(),
                tool_call_id: call.into(),
                host_epoch,
            }));
        }
        Ok(self
            .managed_worker()
            .then(|| ExecutionResourceOwner::NativeWorker {
                workspace_id: bot.workspace_id,
                execution: self.identity.clone(),
                tool_call_id: Some(call.into()),
                host_epoch,
            }))
    }

    fn isolated_non_git_root(&self, path: &Path) -> bool {
        let global_root = self.direct_global
            || (self.managed_worker()
                && std::fs::canonicalize(&self.home)
                    .is_ok_and(|home| self.workspace == home.join("global-workspace")));
        global_root
            && path.starts_with(&self.workspace)
            && std::fs::symlink_metadata(self.workspace.join(".git"))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    }

    fn checkout_scope_for(&self, path: &Path) -> Result<ExecutionResourceScope, HostError> {
        if self.isolated_non_git_root(path) {
            Ok(ExecutionResourceScope::Directory {
                path: path_string(&self.workspace)?,
            })
        } else {
            checkout_scope(path)
        }
    }

    fn git_common_dir_for(&self, path: &Path) -> Result<Option<PathBuf>, HostError> {
        if self.isolated_non_git_root(path) {
            Ok(None)
        } else {
            Ok(peer_store::git_common_dir(path)?)
        }
    }

    pub(super) fn governed_effect_scopes(
        &self,
        effect: &dyn PreparedEffect,
    ) -> Result<Vec<ExecutionResourceScope>, HostError> {
        let scopes = effect.scopes()?;
        if let Some(facts) = effect.write_scope_facts()
            && (facts["kind"] == "external_write" || facts["kind"] == "recoverable_cleanup")
        {
            if effect.permission() != ProviderPermission::FileWrite
                || !effect.requires_once_approval()
                || self.direct_remote
                || self.direct_background
                || self.automation_policy.is_some()
                || self.access.bot_principal()?.is_none()
                || self.worker.is_some()
                || self.is_managed_worktree_checkout()
                || !(self.surface == ExecutionSurface::DirectTurn || self.managed_worker())
                || self
                    .delegated_contract
                    .as_ref()
                    .is_some_and(|c| c.read_only)
                || scopes.is_empty() || !facts["fileReview"]["items"].as_array().is_some_and(|items|items.len()==scopes.len() && items.iter().zip(&scopes).all(|(i,s)|matches!(s,ExecutionResourceScope::File{path} if i["path"]==*path)))
            {
                return Err(HostError("execution_resource_scope_denied"));
            }
            return Ok(scopes);
        }
        if self.surface != ExecutionSurface::DirectTurn && !self.managed_worker() {
            return Ok(scopes);
        }
        match effect.permission() {
            ProviderPermission::FileWrite => {
                if scopes.is_empty() {
                    return Err(HostError("execution_resource_scope_unknown"));
                }
                let binding = self.providers.write_scope();
                if let Some(binding) = binding {
                    binding.check_workspace(&self.workspace)?;
                }
                let common = self.git_common_dir_for(&self.workspace)?;
                for scope in &scopes {
                    let path = match scope {
                        ExecutionResourceScope::File { path }
                        | ExecutionResourceScope::Directory { path } => path,
                        ExecutionResourceScope::GitCommonDir { path }
                            if binding.is_some()
                                && effect.requires_process_approval()
                                && common.as_deref() == Some(Path::new(path)) =>
                        {
                            continue;
                        }
                        _ => return Err(HostError("execution_resource_scope_unknown")),
                    };
                    let path = Path::new(path);
                    if !binding.map_or_else(
                        || path.starts_with(&self.workspace),
                        |binding| binding.contains(path),
                    ) || path.strip_prefix(&self.workspace).is_ok_and(|relative| {
                        relative
                            .components()
                            .any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
                    }) || common.as_ref().is_some_and(|git| path.starts_with(git))
                    {
                        return Err(HostError("execution_resource_scope_denied"));
                    }
                }
                let mut scopes = scopes;
                let checkout = self.checkout_scope_for(&self.workspace)?;
                if !scopes.contains(&checkout) {
                    scopes.push(checkout);
                }
                Ok(scopes)
            }
            ProviderPermission::ProjectWrite => {
                if self.surface != ExecutionSurface::DirectTurn
                    || !self.direct_global
                    || self.direct_remote
                    || !matches!(
                        scopes.as_slice(),
                        [ExecutionResourceScope::Directory { .. }]
                    )
                {
                    return Err(HostError("execution_resource_scope_denied"));
                }
                Ok(scopes)
            }
            ProviderPermission::Shell | ProviderPermission::Mcp => {
                let mut roots = vec![self.workspace.as_path()];
                if effect.permission() == ProviderPermission::Shell
                    && let Some(ExecutionResourceScope::Directory { path }) = scopes.first()
                {
                    roots.push(Path::new(path));
                }
                let mut claims = Vec::new();
                for root in roots {
                    claims.push(self.checkout_scope_for(root)?);
                    if let Some(path) = self.git_common_dir_for(root)? {
                        claims.push(ExecutionResourceScope::GitCommonDir {
                            path: path_string(&path)?,
                        });
                    }
                }
                claims.dedup();
                Ok(claims)
            }
            _ => Ok(scopes),
        }
    }

    pub(super) async fn dispatch_tool(
        &mut self,
        effect: Box<dyn PreparedEffect>,
        grant: &mut ToolGrant,
        dispatch: &str,
        scopes: &[ExecutionResourceScope],
    ) -> Result<(EffectOutcome, Option<HostError>, bool), HostError> {
        if let Err(error) = self.check_delegated_action_gate() {
            return Ok((EffectOutcome::not_dispatched(error.0), Some(error), false));
        }
        let needs_claim = matches!(
            effect.permission(),
            ProviderPermission::FileWrite
                | ProviderPermission::ProjectWrite
                | ProviderPermission::Shell
                | ProviderPermission::Mcp
        ) && (self.surface == ExecutionSurface::DirectTurn
            || self.managed_worker());
        if grant.admission.is_some() || needs_claim {
            self.validate_grant(grant, effect.args())?;
        }
        if grant.admission.is_some() {
            let run = self
                .store
                .read_conversation_execution(&self.identity.conversation_id)?
                .ok_or(HostError("conversation_execution_changed"))?;
            let pending = run
                .pending_tools
                .iter()
                .find(|pending| pending.tool_call_id == grant.call)
                .ok_or(HostError("conversation_execution_changed"))?;
            if pending.admission != grant.admission
                || pending.args_digest != grant.digest
                || pending.declared_scopes
                    != scopes.iter().map(|scope| json!(scope)).collect::<Vec<_>>()
                || self.governed_effect_scopes(effect.as_ref())? != scopes
            {
                return Ok((
                    EffectOutcome::not_dispatched("permission_policy_changed"),
                    None,
                    false,
                ));
            }
        }
        if needs_claim && let Some(blocker) = self.claim_effect(&grant.call, scopes)? {
            let mut outcome = EffectOutcome::not_dispatched("execution_resource_conflict");
            outcome.output = json!({"resourceConflict": &blocker, "message": blocker.message});
            return Ok((outcome, None, false));
        }
        let receipt =
            self.store
                .dispatch_conversation_tool(&mut self.run, &grant.call, &now(), None)?;
        self.publication(receipt)?;
        if self.surface == ExecutionSurface::DirectTurn {
            self.direct_admitted_at = Some(std::time::Instant::now());
        }
        self.launch(effect, grant, dispatch).await
    }

    fn claim_effect(
        &mut self,
        call: &str,
        scopes: &[ExecutionResourceScope],
    ) -> Result<Option<peer_store::ResourceBlocker>, HostError> {
        let Some(owner) = self.claim_owner(call)? else {
            return Ok(None);
        };
        let connections: Vec<_> = self
            .claims
            .tools
            .iter()
            .filter(|(id, claim)| id.as_str() != call && claim.live_connection)
            .map(|(_, claim)| claim.token.clone())
            .collect();
        if let Some(held) = self.claims.tools.get_mut(call) {
            return Ok(held
                .store
                .extend_owned(&held.token, scopes, &connections, &now())?);
        }
        let mut store = ExecutionResourceStore::open_or_initialize(&self.home)?;
        let parent = self.claims.worker.as_ref().map(|claim| &claim.token);
        match store.acquire_owned_with_connections(owner, scopes, parent, &connections, &now())? {
            ResourceAcquire::Acquired(token) => {
                let mut claim = ScopedClaim::new(store, token);
                claim.store.dispatch_owned(&claim.token, &now())?;
                self.claims.tools.insert(call.into(), claim);
                Ok(None)
            }
            ResourceAcquire::Blocked(blocker) => Ok(Some(blocker)),
        }
    }

    pub(super) fn claim_hook_resources(&mut self, call: &str) -> Result<(), HostError> {
        if self.surface != ExecutionSurface::DirectTurn && self.claims.worker.is_none() {
            return Ok(());
        }
        let mut scopes = vec![self.checkout_scope_for(&self.workspace)?];
        if let Some(common) = self.git_common_dir_for(&self.workspace)? {
            scopes.push(ExecutionResourceScope::GitCommonDir {
                path: path_string(&common)?,
            });
        }
        if self.claim_effect(call, &scopes)?.is_some() {
            return Err(HostError("execution_resource_conflict"));
        }
        // Post hooks run after a file may have been atomically replaced;
        // their authorization is checked against the opaque checkout scope.
        Ok(())
    }

    pub(super) fn settle_tool_claim_after_effect(&mut self, call: &str) -> Result<(), HostError> {
        if let Some(claim) = self.claims.tools.get_mut(call) {
            let run = self
                .store
                .read_conversation_execution(&self.identity.conversation_id)?
                .ok_or(HostError("conversation_execution_changed"))?;
            // An MCP connection is a live opaque writer until it drains.
            // Foreground Shell's journal independently proves the current
            // command ended and gates each new command behind fresh admission.
            if run.handles.iter().any(|handle| {
                handle["toolCallId"] == call && handle["metadata"]["kind"] == "mcp_connection"
            }) {
                claim.store.keep_live_connection(&claim.token, &now())?;
                claim.live_connection = true;
                claim.retained_on_drop = true;
                return Ok(());
            }
            self.settle_tool_claim(call)?;
        }
        Ok(())
    }

    pub(super) fn retain_uncontained_claim(&mut self, call: &str) {
        if let Some(claim) = self.claims.tools.get_mut(call) {
            claim.retained_on_drop = true;
        }
    }

    pub(super) fn settle_tool_claim(&mut self, call: &str) -> Result<(), HostError> {
        if let Some(claim) = self.claims.tools.remove(call) {
            claim.finish()?;
        }
        Ok(())
    }
}

fn path_string(path: &Path) -> Result<String, HostError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(HostError("execution_resource_scope_unknown"))
}

pub(super) fn checkout_scope(path: &Path) -> Result<ExecutionResourceScope, HostError> {
    Ok(peer_store::checkout_write_scope(path)?)
}

pub(super) fn reconcile_stopped_claims(
    home: &Path,
    conversation_id: &str,
) -> Result<(), HostError> {
    let file = home.join("project-runtime/execution-resources.sqlite");
    if file
        .try_exists()
        .map_err(|_| HostError("execution_resource_store_unavailable"))?
    {
        ExecutionResourceStore::open_existing_writable(home)?.reconcile_conversation_claims(
            home,
            conversation_id,
            &now(),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ScopedClaim;
    use peer_protocol::ExecutionResourceOwner;
    use peer_store::{ExecutionResourceStore, ResourceAcquire};

    fn direct(label: &str) -> ExecutionResourceOwner {
        ExecutionResourceOwner::DirectTurn {
            workspace_id: format!("ws-{label}"),
            conversation_id: format!("conv-{label}"),
            turn_id: format!("turn-{label}"),
            tool_call_id: format!("call-{label}"),
            host_epoch: "epoch".into(),
        }
    }

    fn directory(path: &std::path::Path) -> peer_protocol::ExecutionResourceScope {
        peer_protocol::ExecutionResourceScope::Directory {
            path: path.to_str().unwrap().into(),
        }
    }

    fn hold(
        home: &std::path::Path,
        dir: &std::path::Path,
        label: &str,
    ) -> (ExecutionResourceStore, peer_store::OwnedResourceClaim) {
        let mut store = ExecutionResourceStore::open_or_initialize(home).unwrap();
        match store
            .acquire_owned(
                direct(label),
                std::slice::from_ref(&directory(dir)),
                None,
                "2026-12-08T10:00:00.000Z",
            )
            .unwrap()
        {
            ResourceAcquire::Acquired(token) => (store, token),
            ResourceAcquire::Blocked(blocker) => panic!("{blocker:?}"),
        }
    }

    #[test]
    fn drop_after_cancel_releases_the_claim() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (store, token) = hold(home.path(), dir.path(), "cancelled");
        let id = token.id().to_owned();
        drop(ScopedClaim::new(store, token));

        let store = ExecutionResourceStore::open_existing(home.path()).unwrap();
        let status = store.owner_status(&id).unwrap().unwrap();
        assert_eq!(status.state, "released");
        assert!(!status.live);
        assert!(status.release_reason.is_none());

        let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
        assert!(matches!(
            store
                .acquire_owned(
                    direct("next"),
                    std::slice::from_ref(&directory(dir.path())),
                    None,
                    "2026-12-08T10:00:01.000Z",
                )
                .unwrap(),
            ResourceAcquire::Acquired(_)
        ));
    }

    #[test]
    fn drop_of_an_uncontained_child_stays_until_the_next_acquire() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (store, token) = hold(home.path(), dir.path(), "child");
        let id = token.id().to_owned();
        let mut claim = ScopedClaim::new(store, token);
        claim.retained_on_drop = true;
        drop(claim);

        let store = ExecutionResourceStore::open_existing(home.path()).unwrap();
        let status = store.owner_status(&id).unwrap().unwrap();
        assert_eq!(status.state, "retained_unknown");
        assert!(status.release_reason.is_none());

        let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
        assert!(matches!(
            store
                .acquire_owned(
                    direct("next"),
                    std::slice::from_ref(&directory(dir.path())),
                    None,
                    "2026-12-08T10:00:01.000Z",
                )
                .unwrap(),
            ResourceAcquire::Acquired(_)
        ));
        let audit = store.stored_release(&id).unwrap().unwrap();
        assert_eq!(audit["releaseReason"], "owner_dead_auto_reaped");
    }
}
