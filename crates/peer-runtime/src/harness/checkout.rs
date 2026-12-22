//! Revalidate the ADR 144 / ADR 164 checkout claim against the frozen Worker
//! and the exact file-change proposal. This check does not grant a tool permission.
use crate::providers::WriteScope;
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use peer_store::{ExecutionResourceStore, OwnedResourceClaim};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub enum WorkerCheckout {
    ManagedWorktree {
        store: ExecutionResourceStore,
        claim: OwnedResourceClaim,
        root: PathBuf,
        scope: WriteScope,
        lease: String,
        frozen: RuntimeFrozenIdentity,
    },
    InPlace {
        store: Option<ExecutionResourceStore>,
        claim: Option<OwnedResourceClaim>,
        root: PathBuf,
        canonical_root: PathBuf,
        scope: WriteScope,
        lease: String,
        frozen: RuntimeFrozenIdentity,
        read_only: bool,
    },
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
        Ok(Self::ManagedWorktree {
            store,
            claim,
            root,
            scope,
            lease: lease.into(),
            frozen: frozen.clone(),
        })
    }

    pub fn bind_in_place(
        home: &Path,
        root: &Path,
        authorized_root: &Path,
        frozen: &RuntimeFrozenIdentity,
        claim: Option<OwnedResourceClaim>,
        lease: &str,
        read_only: bool,
    ) -> Result<Self, &'static str> {
        let error = "runtime_checkout_unverified";
        if frozen.worktree_id.is_some() {
            return Err(error);
        }
        let canonical_root = root.canonicalize().map_err(|_| error)?;
        let canonical_authorized = authorized_root.canonicalize().map_err(|_| error)?;
        let canonical_home = home.canonicalize().map_err(|_| error)?;
        if !canonical_root.is_dir() || !canonical_root.starts_with(&canonical_authorized) {
            return Err(error);
        }
        if canonical_root.starts_with(&canonical_home)
            && canonical_root != canonical_home.join("global-workspace")
        {
            return Err(error);
        }
        let store = if let Some(claim) = claim.as_ref() {
            let store = ExecutionResourceStore::open_or_initialize(home).map_err(|_| error)?;
            store
                .admit_worker_checkout(claim, &canonical_root, &frozen.attempt_id, lease)
                .map_err(|_| error)?;
            Some(store)
        } else {
            None
        };
        let scope = WriteScope::open(home, &canonical_root, &frozen.run_id).map_err(|_| error)?;
        Ok(Self::InPlace {
            store,
            claim,
            root: root.to_path_buf(),
            canonical_root,
            scope,
            lease: lease.into(),
            frozen: frozen.clone(),
            read_only,
        })
    }

    pub fn canonical_root(&self) -> &Path {
        match self {
            Self::ManagedWorktree { root, .. } => root,
            Self::InPlace { canonical_root, .. } => canonical_root,
        }
    }

    pub fn is_in_place(&self) -> bool {
        matches!(self, Self::InPlace { .. })
    }

    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::InPlace {
                read_only: true,
                ..
            }
        )
    }

    pub(super) fn covers(&self, f: &RuntimeFrozenIdentity, cwd: &Path, item: &Value) -> bool {
        let (store_claim, root, scope, lease, frozen) = match self {
            Self::ManagedWorktree {
                store,
                claim,
                root,
                scope,
                lease,
                frozen,
            } => (Some((store, claim)), root.as_path(), scope, lease, frozen),
            Self::InPlace {
                read_only: true, ..
            } => return false,
            Self::InPlace {
                store,
                claim,
                canonical_root,
                scope,
                lease,
                frozen,
                read_only: false,
                ..
            } => (
                store.as_ref().zip(claim.as_ref()),
                canonical_root.as_path(),
                scope,
                lease,
                frozen,
            ),
        };
        let checks = || -> Option<()> {
            if f != frozen || cwd != root {
                return None;
            }
            if let Some((store, claim)) = store_claim {
                store
                    .admit_worker_checkout(claim, root, &f.attempt_id, lease)
                    .ok()?;
            }
            if item["type"] == "commandExecution" {
                super::codex_approval::command_cwd(root, item)?;
                let command = item["command"].as_str()?;
                return (!super::permissions::command_accesses_protected_resource(command))
                    .then_some(());
            }
            if item["type"] != "fileChange" {
                return None;
            }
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
                let path = scope.file(root, c["path"].as_str()?).ok()?;
                if !path.starts_with(root) {
                    return None;
                }
            }
            Some(())
        };
        checks().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn sample_identity(worktree_id: Option<&str>) -> RuntimeFrozenIdentity {
        serde_json::from_value(json!({
            "runRuntimeKind": "codex",
            "runtimeInstanceId": "codex-default",
            "runId": "run-inplace-1",
            "turnId": "turn-1",
            "attemptId": "attempt-1",
            "worktreeId": worktree_id,
        }))
        .unwrap()
    }

    #[test]
    fn in_place_worker_checkout_validates_authorized_root_and_blocks_escapes() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let global_sandbox = home.path().join("global-workspace");
        let internal_secret = home.path().join("projects");
        fs::create_dir_all(&global_sandbox).unwrap();
        fs::create_dir_all(&internal_secret).unwrap();

        let id = sample_identity(None);
        let checkout = WorkerCheckout::bind_in_place(
            home.path(),
            workspace.path(),
            workspace.path(),
            &id,
            None,
            "lease-1",
            false,
        )
        .expect("ordinary non-Git folder must bind InPlace");
        assert!(checkout.is_in_place());
        assert!(!checkout.is_read_only());
        assert_eq!(
            checkout.canonical_root(),
            workspace.path().canonicalize().unwrap()
        );

        let file_change = json!({
            "type": "fileChange",
            "changes": [{"kind": {"type": "add"}, "path": "notes.md"}]
        });
        assert!(checkout.covers(&id, checkout.canonical_root(), &file_change));

        let root = checkout.canonical_root();
        let proposal = |cwd: &Path, command: &str| json!({"type":"commandExecution","cwd":cwd,"command":command});
        assert!(checkout.covers(&id, root, &proposal(root, "ls")));
        assert!(!checkout.covers(&id, root, &proposal(outside.path(), "ls")));
        assert!(!checkout.covers(&id, root, &proposal(root, "cat .ssh/id_rsa")));
        let mut expired = id.clone();
        expired.attempt_id = "other-attempt".into();
        assert!(!checkout.covers(&expired, root, &file_change));
        let read_only = WorkerCheckout::bind_in_place(
            home.path(),
            workspace.path(),
            workspace.path(),
            &id,
            None,
            "lease-ro",
            true,
        )
        .expect("read-only InPlace must bind");
        assert!(read_only.is_read_only());
        assert!(!read_only.covers(&id, read_only.canonical_root(), &file_change));

        // Global Bot sandbox inside Peer home is allowed.
        let global = WorkerCheckout::bind_in_place(
            home.path(),
            &global_sandbox,
            &global_sandbox,
            &id,
            None,
            "lease-global",
            false,
        )
        .expect("global-workspace must bind InPlace");
        assert!(global.is_in_place());

        // Any other internal Peer home folder is rejected.
        assert_eq!(
            WorkerCheckout::bind_in_place(
                home.path(),
                &internal_secret,
                &internal_secret,
                &id,
                None,
                "lease-bad",
                false,
            )
            .err(),
            Some("runtime_checkout_unverified")
        );

        // Outside authorized root is rejected.
        assert_eq!(
            WorkerCheckout::bind_in_place(
                home.path(),
                outside.path(),
                workspace.path(),
                &id,
                None,
                "lease-escape",
                false,
            )
            .err(),
            Some("runtime_checkout_unverified")
        );

        // Spoofed worktree_id on bind_in_place is rejected.
        let spoofed = sample_identity(Some("dead-beef"));
        assert_eq!(
            WorkerCheckout::bind_in_place(
                home.path(),
                workspace.path(),
                workspace.path(),
                &spoofed,
                None,
                "lease-spoof",
                false,
            )
            .err(),
            Some("runtime_checkout_unverified")
        );
    }
}
