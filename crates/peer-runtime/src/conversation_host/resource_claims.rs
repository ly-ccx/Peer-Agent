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
        if !self.closed {
            // If this fallback cannot write, the existing record still blocks.
            if self.retained_on_drop {
                let _ = self.store.retain_owned_unknown(&self.token, &now());
            } else {
                let _ = self.store.finish_owned(&self.token, &now());
            }
        }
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

    pub(super) fn reserve_worker_checkout(&mut self) -> Result<(), HostError> {
        if !self.managed_worker()
            || (self.surface == ExecutionSurface::DelegatedWork
                && self
                    .delegated_contract
                    .as_ref()
                    .is_some_and(|contract| contract.read_only))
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
                let mut claim = ScopedClaim::new(store, token);
                claim.retained_on_drop = true;
                self.claims.worker = Some(claim);
                Ok(())
            }
            ResourceAcquire::Blocked(_) => Err(HostError("execution_resource_waiting")),
        }
    }

    pub(super) fn admit_worker_checkout(&self) -> Result<(), HostError> {
        if let Some(worker) = &self.claims.worker {
            worker.admit()?;
        }
        Ok(())
    }

    pub(super) fn release_worker_checkout(&mut self) -> Result<(), HostError> {
        if !self.claims.tools.is_empty() {
            let run = self
                .store
                .read_conversation_execution(&self.identity.conversation_id)?
                .ok_or(HostError("conversation_execution_changed"))?;
            for (call, claim) in std::mem::take(&mut self.claims.tools) {
                if !run
                    .pending_tools
                    .iter()
                    .any(|pending| pending.tool_call_id == call)
                {
                    claim.finish()?;
                }
                // A pending dispatch deliberately drops into RetainedUnknown.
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
            let legacy_stop =
                blocker.owner_kind == "legacy_plan" && blocker.code == "execution_stop_unconfirmed";
            outcome.output = json!({"resourceConflict": blocker});
            if legacy_stop {
                outcome.output["message"] = json!(
                    "An older task is still protecting this directory because its stop was never confirmed. Nothing was dispatched. Inspect the claimId in obligationIds with inspect_execution_obligation. The user can select Review workspace protection in Desktop to review and authorize release."
                );
            }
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
                claim.retained_on_drop = true;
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
                return Ok(());
            }
            self.settle_tool_claim(call)?;
        }
        Ok(())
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
