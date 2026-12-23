//! Scoped task-branch publishing through the Worker tool lifecycle.
use super::*;
use peer_protocol::ExecutionResourceScope;
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError as HostError, ProviderPermission},
    providers::{
        CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, PreparedEffect,
        ProviderCall,
    },
    sandbox_runtime::{
        Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade, ScanInput, digest,
    },
};
use std::path::Component;

pub(crate) use peer_store::vault_rules::TASK_COMMIT_CAPABILITY;

#[derive(Clone)]
pub(crate) struct TaskCommitProvider {
    adapter: GoalWorktreeAdapter,
    binding: Value,
    run_id: String,
    attempt_id: String,
}

impl TaskCommitProvider {
    pub(crate) fn new(
        adapter: GoalWorktreeAdapter,
        binding: Value,
        runtime: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
    ) -> Self {
        Self {
            adapter,
            binding,
            run_id: runtime.run_id.clone(),
            attempt_id: runtime.attempt_id.clone(),
        }
    }

    fn path(&self, field: &str) -> Result<&Path, HostError> {
        self.binding[field]
            .as_str()
            .map(Path::new)
            .ok_or(HostError("worktree_identity_mismatch"))
    }

    fn check_tree(&self) -> Result<(), HostError> {
        if !verify_binding(&self.binding) {
            return Err(HostError("worktree_identity_mismatch"));
        }
        if !lifecycle::metadata_idle(self.path("executionRoot")?)
            .map_err(|error| HostError(error.code))?
        {
            return Err(HostError("worktree_git_operation_pending"));
        }
        Ok(())
    }
}

fn commit_paths(args: &Value) -> Result<Vec<&str>, HostError> {
    let paths = args["paths"]
        .as_array()
        .filter(|paths| !paths.is_empty() && paths.len() <= 32)
        .ok_or(HostError("tool_arguments_invalid"))?;
    paths
        .iter()
        .map(|path| {
            let path = path
                .as_str()
                .filter(|path| !path.is_empty() && path.len() <= 1024)
                .ok_or(HostError("tool_arguments_invalid"))?;
            if path.contains(['\\', ':', '\0'])
                || Path::new(path)
                    .components()
                    .any(|component| match component {
                        Component::Normal(name) => {
                            let raw = name.to_string_lossy();
                            let trimmed = raw.trim_end_matches(['.', ' ']).to_ascii_lowercase();
                            trimmed == ".git"
                                || (trimmed.starts_with(".env")
                                    && !matches!(
                                        trimmed.as_str(),
                                        ".env.example" | ".env.sample" | ".env.template"
                                    ))
                        }
                        _ => true,
                    })
                || peer_runtime::harness::is_protected_runtime_path(Path::new(path))
            {
                return Err(HostError("tool_arguments_invalid"));
            }
            Ok(path)
        })
        .collect()
}

impl CapabilityProvider for TaskCommitProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        vec![(
            "commit_task_changes".to_owned(),
            json!({
                "capabilityId": TASK_COMMIT_CAPABILITY,
                "displayName": "Commit task changes",
                "description": "Commit the listed task-local paths onto the bound task branch before handing off. This changes only the task branch and Git metadata needed for the commit.",
                "riskLevel": "L2_low_write",
                "modeScopes": ["chat","goal"],
                "inputSchema": {
                    "type":"object",
                    "properties": {
                        "paths":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":32},
                        "message":{"type":"string","minLength":1,"maxLength":1024},
                    },
                    "required":["paths","message"],"additionalProperties":false,
                }
            }),
        )]
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        _: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        if capability != TASK_COMMIT_CAPABILITY || workspace != self.path("executionRoot")? {
            return Err(HostError("worktree_identity_mismatch"));
        }
        if args.as_object().is_none_or(|args| args.len() != 2)
            || !args["message"].as_str().is_some_and(|message| {
                !message.trim().is_empty() && message.len() <= 1024 && !message.contains('\0')
            })
        {
            return Err(HostError("tool_arguments_invalid"));
        }
        commit_paths(&args)?;
        Ok(Box::new(TaskCommit {
            provider: self.clone(),
            args,
            admission: None,
        }))
    }
}

/// Git writes candidate blobs, trees and the commit as loose objects in the
/// private overlay. Promote them only after exact-tree scanning and admission.
fn publish_loose_objects(private: &Path, shared: &Path) -> io::Result<()> {
    for directory in fs::read_dir(private)? {
        let directory = directory?;
        let prefix = directory.file_name();
        let valid_prefix = prefix.to_str().is_some_and(|prefix| {
            prefix.len() == 2 && prefix.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
        if !valid_prefix || !directory.file_type()?.is_dir() {
            return Err(io::Error::other("unexpected Git object directory"));
        }
        let target = shared.join(prefix);
        fs::create_dir_all(&target)?;
        if target.canonicalize()? != target {
            return Err(io::Error::other("Git object directory changed"));
        }
        for object in fs::read_dir(directory.path())? {
            let object = object?;
            let name = object.file_name();
            let valid_object = name.to_str().is_some_and(|name| {
                matches!(name.len(), 38 | 62) && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
            if !valid_object || !object.file_type()?.is_file() {
                return Err(io::Error::other("unexpected Git loose object"));
            }
            let destination = target.join(name);
            if destination
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
            {
                continue;
            }
            let mut file = tempfile::NamedTempFile::new_in(&target)?;
            io::copy(&mut fs::File::open(object.path())?, &mut file)?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(&destination) {
                Ok(_) => (),
                Err(error)
                    if error.error.kind() == io::ErrorKind::AlreadyExists
                        && destination
                            .symlink_metadata()
                            .is_ok_and(|meta| meta.is_file()) => {}
                Err(error) => return Err(error.error),
            }
        }
    }
    Ok(())
}

struct IndexLock(PathBuf);

impl IndexLock {
    fn install(mut self, index: &Path) -> Result<(), HostError> {
        let path = std::mem::take(&mut self.0);
        fs::rename(path, index).map_err(|_| HostError("execution_outcome_unknown"))?;
        Ok(())
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

struct TaskCommit {
    provider: TaskCommitProvider,
    args: Value,
    admission: Option<EffectAdmission>,
}

impl TaskCommit {
    fn run(
        &self,
        cancel: &CancellationToken,
        port: &EffectAdmission,
        runtime: &tokio::runtime::Handle,
        call: &ProviderCall,
    ) -> EffectOutcome {
        let result = (|| -> Result<Value, HostError> {
            let common = self.provider.path("repoCommonDir")?;
            let _locked = self
                .provider
                .adapter
                .common_lock(common)
                .map_err(|error| HostError(error.code))?;
            self.provider.check_tree()?;
            let tree = self.provider.path("executionRoot")?;
            let paths = commit_paths(&self.args)?;
            let before =
                resolve_commit(tree, "HEAD").ok_or(HostError("worktree_identity_mismatch"))?;
            let staged = || {
                local_checkout_git(
                    tree,
                    &[
                        "diff",
                        "--cached",
                        "--name-only",
                        "--no-ext-diff",
                        "--no-textconv",
                    ],
                )
                .map_err(|_| HostError("worktree_git_index_unavailable"))
            };
            if !staged()?.is_empty() {
                return Err(HostError("worktree_git_index_not_empty"));
            }
            if cancel.is_cancelled() {
                return Err(HostError("CANCELLED"));
            }
            runtime.block_on(port.check())?;
            let git_add = ["--literal-pathspecs", "add", "--all", "--"]
                .into_iter()
                .chain(paths)
                .collect::<Vec<_>>();
            let home = &self.provider.adapter.data_home;
            let dir = tempfile::tempdir_in(home)
                .map_err(|_| HostError("worktree_git_index_unavailable"))?;
            let private = dir.path().join("index");
            let git_dir = git_path(tree, "--absolute-git-dir")
                .ok_or(HostError("worktree_identity_mismatch"))?;
            let index = git_dir.join("index");
            let original_index =
                fs::read(&index).map_err(|_| HostError("worktree_git_index_unavailable"))?;
            if !index.symlink_metadata().is_ok_and(|meta| meta.is_file()) || !staged()?.is_empty() {
                return Err(HostError("worktree_git_index_not_empty"));
            }
            let branch = local_checkout_git(tree, &["symbolic-ref", "HEAD"])
                .map_err(|_| HostError("worktree_identity_mismatch"))?;
            let expected_branch = self.provider.binding["branch"]
                .as_str()
                .ok_or(HostError("worktree_identity_mismatch"))?;
            if branch != format!("refs/heads/{expected_branch}") {
                return Err(HostError("worktree_identity_mismatch"));
            }
            let private_objects = dir.path().join("objects");
            let shared_objects = common.join("objects");
            fs::create_dir(&private_objects)
                .map_err(|_| HostError("worktree_git_candidate_unavailable"))?;
            if shared_objects.canonicalize().as_deref().ok() != Some(shared_objects.as_path()) {
                return Err(HostError("worktree_git_candidate_unavailable"));
            }
            let environment = GitEnvironment {
                publish: false,
                index: Some(&private),
                object_overlay: Some((&private_objects, &shared_objects)),
            };
            let private_git = |args: &[&str]| {
                local_checkout_output_with_environment(tree, args, environment)
                    .and_then(git_result)
                    .map_err(|_| HostError("worktree_git_candidate_unavailable"))
            };
            private_git(&["read-tree", &before])?;
            let base_tree = private_git(&["write-tree"])?;
            private_git(&git_add)?;
            let candidate = private_git(&["write-tree"])?;
            if base_tree == candidate {
                return Ok(json!({"status":"nothing_to_commit","commitSha":before}));
            }
            let objects = hook_scan::candidate(tree, &base_tree, &candidate, environment);
            let message = self.args["message"]
                .as_str()
                .expect("validated commit message");
            let views = objects.as_ref().map(|blobs| {
                blobs
                    .iter()
                    .map(Vec::as_slice)
                    .chain([message.as_bytes()])
                    .collect::<Vec<_>>()
            });
            let owner = port
                .execution_owner()
                .ok_or(HostError("execution_admission_closed"))?;
            let lease = format!("{}:{}", owner.host_id, owner.acquired_at);
            RuntimeSandboxFacade::check_hook(
                home,
                LifecycleIdentity {
                    run: &self.provider.run_id,
                    attempt: &self.provider.attempt_id,
                    lease: &lease,
                    effect: call.tool_call_id(),
                },
                HookPhase::PreCommit,
                digest(format!("{before}:{candidate}:{message}").as_bytes()),
                Action::Commit {
                    candidate: views
                        .as_deref()
                        .map_or(ScanInput::Unavailable, ScanInput::Frozen),
                    gate_verified: true,
                },
                cancel,
            )
            .map_err(HostError)?;
            self.provider.check_tree()?;
            private_git(&git_add)?;
            if private_git(&["write-tree"])? != candidate {
                return Err(HostError("worktree_git_candidate_changed"));
            }
            let commit = private_git(&["commit-tree", &candidate, "-p", &before, "-m", message])?;
            if !valid_oid(&commit) {
                return Err(HostError("worktree_git_candidate_unavailable"));
            }
            runtime.block_on(port.check())?;
            let mut lock = tempfile::NamedTempFile::new_in(&git_dir)
                .map_err(|_| HostError("worktree_git_index_unavailable"))?;
            io::copy(
                &mut fs::File::open(&private)
                    .map_err(|_| HostError("worktree_git_index_unavailable"))?,
                &mut lock,
            )
            .map_err(|_| HostError("worktree_git_index_unavailable"))?;
            lock.as_file()
                .sync_all()
                .map_err(|_| HostError("worktree_git_index_unavailable"))?;
            let index_lock = git_dir.join("index.lock");
            let lock = lock
                .into_temp_path()
                .persist_noclobber(&index_lock)
                .map(|()| IndexLock(index_lock))
                .map_err(|_| HostError("worktree_git_operation_pending"))?;
            if !verify_binding(&self.provider.binding)
                || fs::read(&index).ok().as_ref() != Some(&original_index)
                || local_checkout_git(tree, &["symbolic-ref", "HEAD"])
                    .ok()
                    .as_ref()
                    != Some(&branch)
                || resolve_commit(tree, "HEAD").as_ref() != Some(&before)
            {
                return Err(HostError("worktree_git_candidate_changed"));
            }
            runtime.block_on(port.check())?;
            if cancel.is_cancelled() {
                return Err(HostError("CANCELLED"));
            }
            publish_loose_objects(&private_objects, &shared_objects)
                .map_err(|_| HostError("worktree_git_object_publish_failed"))?;
            runtime.block_on(port.check())?;
            if cancel.is_cancelled() {
                return Err(HostError("CANCELLED"));
            }
            local_checkout_git(
                tree,
                &[
                    "update-ref",
                    "-m",
                    "Peer task commit",
                    &branch,
                    &commit,
                    &before,
                ],
            )
            .map_err(|_| HostError("execution_outcome_unknown"))?;
            lock.install(&index)?;
            if self.provider.check_tree().is_err()
                || resolve_commit(tree, "HEAD").as_ref() != Some(&commit)
            {
                return Err(HostError("execution_outcome_unknown"));
            }
            Ok(json!({"status":"committed","commitSha":commit}))
        })();
        match result {
            Ok(output) => EffectOutcome {
                status: "success",
                output,
                error: None,
                input_diagnostic: None,
                artifacts: vec![],
                ended: true,
                materialization: None,
                not_dispatched: false,
            },
            Err(HostError("execution_outcome_unknown")) => {
                EffectOutcome::failed("execution_outcome_unknown")
            }
            Err(error) => EffectOutcome::not_dispatched(error.0),
        }
    }
}

impl PreparedEffect for TaskCommit {
    fn admission(&mut self, port: EffectAdmission) {
        self.admission = Some(port);
    }
    fn args(&self) -> &Value {
        &self.args
    }
    fn permission(&self) -> ProviderPermission {
        ProviderPermission::FileWrite
    }
    fn requires_process_approval(&self) -> bool {
        true
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(vec![
            peer_store::checkout_write_scope(self.provider.path("executionRoot")?)?,
            ExecutionResourceScope::GitCommonDir {
                path: self.provider.binding["repoCommonDir"]
                    .as_str()
                    .ok_or(HostError("worktree_identity_mismatch"))?
                    .to_owned(),
            },
        ])
    }
    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .admission
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        let runtime = tokio::runtime::Handle::current();
        Ok(Box::pin(async move {
            tokio::task::spawn_blocking(move || self.run(&cancel, &port, &runtime, &call))
                .await
                .unwrap_or_else(|_| EffectOutcome::failed("execution_outcome_unknown"))
        }))
    }
}

#[cfg(test)]
mod r41_commit_guard_tests {
    use super::*;
    #[test]
    fn commit_paths_rejects_sensitive_and_escape_paths() {
        assert!(
            commit_paths(&json!({"paths": ["crates/demo/src/lib.rs", ".env.example"]})).is_ok()
        );
        for bad in [
            ".env",
            ".env.local",
            ".git/hooks/pre-commit",
            "../outside.rs",
            "/etc/passwd",
            "credentials.vault.json",
        ] {
            assert!(
                commit_paths(&json!({"paths": [bad]})).is_err(),
                "should reject {bad}"
            );
        }
    }
}
