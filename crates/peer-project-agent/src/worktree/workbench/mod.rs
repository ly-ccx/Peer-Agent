use super::*;
use crate::SessionSupervisor;
use peer_store::matter::{
    MatterStore, MatterStoreError, matter_directory_identity, worktree_fences::Binding,
};
mod cleanup;
pub(super) use cleanup::ignored_output;
pub(crate) use cleanup::{
    Previews, delivered_head, git_snapshot, handoff_closed_external_landed, observed_head,
    owner_counts,
};
pub(crate) mod ports;
mod refs;

pub(crate) fn store_error(error: MatterStoreError) -> ProjectError {
    ProjectError::code(match error {
        MatterStoreError::Schema { .. } => "UNSUPPORTED_VERSION",
        MatterStoreError::SessionOwned => "WORKTREE_FENCED",
        MatterStoreError::RevisionConflict { .. } => "VERSION_CONFLICT",
        MatterStoreError::OperationConflict => "IDEMPOTENCY_CONFLICT",
        MatterStoreError::Invalid => "INVALID_INPUT",
        MatterStoreError::NotFound => "NOT_FOUND",
        _ => "OUTCOME_UNKNOWN",
    })
}
fn path_key(path: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}
fn physical(path: &Path, common: &Path, branch: &str) -> Value {
    json!({"path":path_key(path),"directory":matter_directory_identity(path),"common":path_key(common),"branch":branch})
}
pub(crate) fn execution_root_key(plan: &Value) -> Option<String> {
    let binding = &plan["deliveryBinding"];
    let path = Path::new(binding["executionRoot"].as_str()?);
    let common = Path::new(binding["repoCommonDir"].as_str().unwrap_or_default());
    let branch = binding["branch"]
        .as_str()
        .or_else(|| binding["targetBranch"].as_str())
        .unwrap_or_default();
    Some(physical(path, common, branch).to_string())
}
pub(crate) fn binding_key(plan: &Value) -> Option<String> {
    let b = &plan["deliveryBinding"];
    let path = Path::new(b["worktreePath"].as_str()?);
    let mut key = physical(
        path,
        Path::new(b["repoCommonDir"].as_str().unwrap_or("")),
        b["branch"].as_str().unwrap_or(""),
    );
    key["scope"] = plan["delegationOrigin"]["workspaceId"].clone();
    key["plan"] = plan["planId"].clone();
    key["created"] = plan["createdAt"].clone();
    key["base"] = b["baselineCommit"].clone();
    Some(key.to_string())
}
pub(crate) fn guard_path(
    home: &Path,
    path: &Path,
    common: &Path,
    branch: &str,
) -> Result<(), ProjectError> {
    let key = physical(path, common, branch).to_string();
    if MatterStore::new(home)
        .query("", peer_store::matter::MatterQuery::binding_fenced(&key))
        .map(Option::unwrap_or_default)
        .map_err(store_error)?
    {
        return Err(ProjectError::code("WORKTREE_FENCED"));
    }
    Ok(())
}

pub(crate) struct Tree {
    pub binding: Binding,
    pub plan: Value,
}
impl Tree {
    pub(crate) fn view(
        &self,
        home: &Path,
        supervisor: &SessionSupervisor,
        ports: Value,
    ) -> Result<Value, ProjectError> {
        let b = &self.plan["deliveryBinding"];
        let ws = self.plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let refs = MatterStore::new(home)
            .query(
                ws,
                peer_store::matter::MatterQuery::worktree_refs(&self.binding.id),
            )
            .and_then(|v| v.ok_or(MatterStoreError::Unavailable))
            .map_err(store_error)?;
        let dirty = supervisor
            .worktree_handle_from_plan(&self.plan, true)
            .ok()
            .flatten()
            .and_then(|h| {
                local_checkout_git(
                    &h.worktree_path,
                    &[
                        "status",
                        "--porcelain=v1",
                        "--untracked-files=all",
                        "--ignored",
                    ],
                )
                .ok()
            })
            .map_or(
                "unknown",
                |text| if text.is_empty() { "clean" } else { "dirty" },
            );
        let matter = self.plan["delegationOrigin"]["matterId"]
            .as_str()
            .into_iter()
            .collect::<Vec<_>>();
        let workers = match supervisor.worker_view(&self.plan) {
            Ok(view) => vec![view],
            Err(_) if !self.plan["delegationOrigin"]["executionGeneration"].is_string() => vec![],
            Err(e) => return Err(e),
        };
        let head = observed_head(home, supervisor, &self.plan);
        let mut result = json!({"head":head,"worktreeId":self.binding.id,"version":self.binding.version,"repo":b["repoKey"],"branch":b["branch"],"baseSha":b["baselineCommit"],"matterIds":matter,"workers":workers,"refs":refs,"dirty":dirty,"lastActiveAt":self.plan["updatedAt"],"ports":ports["ports"]});
        if ports["diagnostic"].is_string() {
            result["portDiagnostic"] = ports["diagnostic"].clone();
        }
        Ok(result)
    }
    pub(crate) fn edit_ref(
        &self,
        home: &Path,
        ws: &str,
        p: &Value,
        add: bool,
    ) -> Result<Value, ProjectError> {
        let bad = || ProjectError::code("INVALID_INPUT");
        let version = p["expectedVersion"].as_u64().ok_or_else(bad)?;
        let reference = if add {
            Some(refs::normalize(
                p["kind"].as_str().ok_or_else(bad)?,
                p["url"].as_str().ok_or_else(bad)?,
            )?)
        } else {
            None
        };
        let key = reference
            .as_ref()
            .map(|r| r.key.as_str())
            .or_else(|| p["normalizedKey"].as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(bad)?;
        MatterStore::new(home)
            .write(ws, |tx| {
                tx.edit_worktree_ref(
                    &self.binding.id,
                    version,
                    key,
                    reference.as_ref().map(|r| (r.kind, r.url.as_str())),
                )
            })
            .map_err(store_error)
    }
}
