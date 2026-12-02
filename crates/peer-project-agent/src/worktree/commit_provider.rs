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
};
use std::path::Component;

pub(crate) const TASK_COMMIT_CAPABILITY: &str = "local.git.commit_task";

#[derive(Clone)]
pub(crate) struct TaskCommitProvider {
    adapter: GoalWorktreeAdapter,
    binding: Value,
}

impl TaskCommitProvider {
    pub(crate) fn new(adapter: GoalWorktreeAdapter, binding: Value) -> Self {
        Self { adapter, binding }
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
                        Component::Normal(name) => name
                            .to_string_lossy()
                            .trim_end_matches(['.', ' '])
                            .eq_ignore_ascii_case(".git"),
                        _ => true,
                    })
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
            let uncertain = |_| HostError("execution_outcome_unknown");
            local_checkout_git(tree, &git_add).map_err(uncertain)?;
            if staged()
                .map_err(|_| HostError("execution_outcome_unknown"))?
                .is_empty()
            {
                return Ok(json!({"status":"nothing_to_commit","commitSha":before}));
            }
            runtime
                .block_on(port.check())
                .map_err(|_| HostError("execution_outcome_unknown"))?;
            self.provider
                .check_tree()
                .map_err(|_| HostError("execution_outcome_unknown"))?;
            if resolve_commit(tree, "HEAD").as_ref() != Some(&before) {
                return Err(HostError("execution_outcome_unknown"));
            }
            local_checkout_git(
                tree,
                &[
                    "commit",
                    "--no-gpg-sign",
                    "--no-verify",
                    "-m",
                    self.args["message"].as_str().unwrap(),
                ],
            )
            .map_err(uncertain)?;
            let commit =
                resolve_commit(tree, "HEAD").ok_or(HostError("execution_outcome_unknown"))?;
            if self.provider.check_tree().is_err()
                || resolve_commit(tree, "HEAD^").as_ref() != Some(&before)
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
        _: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .admission
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        let runtime = tokio::runtime::Handle::current();
        Ok(Box::pin(async move {
            tokio::task::spawn_blocking(move || self.run(&cancel, &port, &runtime))
                .await
                .unwrap_or_else(|_| EffectOutcome::failed("execution_outcome_unknown"))
        }))
    }
}
