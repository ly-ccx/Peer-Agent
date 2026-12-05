//! Revalidate the ADR 144 checkout claim against the frozen Worker and the
//! exact file-change proposal. This check does not grant a tool permission.
use crate::providers::WriteScope;
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use peer_store::{ExecutionResourceStore, OwnedResourceClaim};
use serde_json::Value;
use std::path::{Path, PathBuf};
pub struct WorkerCheckout {
    store: ExecutionResourceStore,
    claim: OwnedResourceClaim,
    root: PathBuf,
    scope: WriteScope,
    lease: String,
    frozen: RuntimeFrozenIdentity,
}
impl WorkerCheckout {
    pub fn bind(
        home: &Path,
        root: &Path,
        primary: &Path,
        frozen: &RuntimeFrozenIdentity,
        claim: OwnedResourceClaim,
        lease: &str,
    ) -> Result<Self, &'static str> {
        let error = "runtime_checkout_unverified";
        let root = root.canonicalize().map_err(|_| error)?;
        let primary = primary.canonicalize().map_err(|_| error)?;
        let (dev, ino) = peer_store::path_dev_ino(&root).map_err(|_| error)?;
        let controlled = home
            .canonicalize()
            .map_err(|_| error)?
            .join("goal-plans/worktrees");
        if primary == root
            || !root.starts_with(controlled)
            || !root
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
            || frozen.worktree_id != Some(format!("{dev:x}-{ino:x}"))
        {
            return Err(error);
        }
        let common = peer_store::git_common_dir(&primary)
            .map_err(|_| error)?
            .ok_or(error)?;
        if peer_store::git_common_dir(&root)
            .map_err(|_| error)?
            .as_ref()
            != Some(&common)
        {
            return Err(error);
        }
        let store = ExecutionResourceStore::open_or_initialize(home).map_err(|_| error)?;
        store
            .admit_worker_checkout(&claim, &root, &frozen.attempt_id, lease)
            .map_err(|_| error)?;
        let scope = WriteScope::open(home, &root, &frozen.run_id).map_err(|_| error)?;
        Ok(Self {
            store,
            claim,
            root,
            scope,
            lease: lease.into(),
            frozen: frozen.clone(),
        })
    }
    pub(super) fn covers(&self, f: &RuntimeFrozenIdentity, cwd: &Path, item: &Value) -> bool {
        let checks = || -> Option<()> {
            if f != &self.frozen || cwd != self.root || item["type"] != "fileChange" {
                return None;
            }
            self.store
                .admit_worker_checkout(&self.claim, &self.root, &f.attempt_id, &self.lease)
                .ok()?;
            let changes = item["changes"].as_array()?;
            if changes.is_empty() || changes.len() > 64 {
                return None;
            }
            for c in changes {
                if !matches!(
                    c["kind"]["type"].as_str(),
                    Some("add" | "update" | "delete")
                ) || !c["kind"]["movePath"].is_null()
                {
                    return None;
                }
                let path = self.scope.file(&self.root, c["path"].as_str()?).ok()?;
                if !path.starts_with(&self.root) {
                    return None;
                }
            }
            Some(())
        };
        checks().is_some()
    }
}
