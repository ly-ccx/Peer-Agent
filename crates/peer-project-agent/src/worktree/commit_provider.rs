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
    workspace_id: String,
    matter_id: Option<String>,
}

impl TaskCommitProvider {
    pub(crate) fn new(
        adapter: GoalWorktreeAdapter,
        binding: Value,
        runtime: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
    ) -> Self {
        let workspace_id = binding["workspaceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let matter_id = binding["matterId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Self {
            adapter,
            binding,
            run_id: runtime.run_id.clone(),
            attempt_id: runtime.attempt_id.clone(),
            workspace_id,
            matter_id,
        }
    }

    pub(crate) fn with_scope(mut self, workspace_id: String, matter_id: Option<String>) -> Self {
        self.workspace_id = workspace_id;
        if matter_id.is_some() {
            self.matter_id = matter_id;
        }
        self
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

fn validate_commit_path(path: &str) -> Result<&str, HostError> {
    if path.is_empty() || path.len() > 1024 {
        return Err(HostError("tool_arguments_invalid"));
    }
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
}

fn commit_paths(args: &Value) -> Result<Vec<String>, HostError> {
    let paths = args["paths"]
        .as_array()
        .filter(|paths| !paths.is_empty() && paths.len() <= 32)
        .ok_or(HostError("tool_arguments_invalid"))?;
    paths
        .iter()
        .map(|path| {
            let path = path.as_str().ok_or(HostError("tool_arguments_invalid"))?;
            validate_commit_path(path).map(str::to_owned)
        })
        .collect()
}

fn discover_dirty_worktree_paths(tree: &Path) -> Result<Vec<String>, HostError> {
    let raw = local_checkout_git(tree, &["status", "--porcelain=v1", "-uall"])
        .map_err(|_| HostError("worktree_git_index_unavailable"))?;
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.len() < 4 {
            continue;
        }
        let body = line[3..].trim();
        let candidate = body
            .rsplit_once(" -> ")
            .map(|(_, after)| after)
            .unwrap_or(body)
            .trim_matches('"');
        if candidate.is_empty() {
            continue;
        }
        validate_commit_path(candidate)?;
        if !out.iter().any(|p| p == candidate) {
            out.push(candidate.to_owned());
        }
    }
    if out.is_empty() || out.len() > 32 {
        return Err(HostError("tool_arguments_invalid"));
    }
    Ok(out)
}

impl CapabilityProvider for TaskCommitProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        vec![(
            "commit_task_changes".to_owned(),
            json!({
                "capabilityId": TASK_COMMIT_CAPABILITY,
                "displayName": "Commit task changes",
                "description": "Commit the listed task-local paths (or all modified/untracked files when all=true) onto the bound task branch before handing off. This changes only the task branch and Git metadata needed for the commit.",
                "riskLevel": "L2_low_write",
                "modeScopes": ["chat","goal"],
                "inputSchema": {
                    "type":"object",
                    "properties": {
                        "paths":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":32},
                        "all":{"type":"boolean"},
                        "message":{"type":"string","minLength":1,"maxLength":1024},
                    },
                    "required":["message"],"additionalProperties":false,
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
        let Some(obj) = args.as_object() else {
            return Err(HostError("tool_arguments_invalid"));
        };
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "paths" | "all" | "message"))
            || !args["message"].as_str().is_some_and(|message| {
                !message.trim().is_empty() && message.len() <= 1024 && !message.contains('\0')
            })
        {
            return Err(HostError("tool_arguments_invalid"));
        }
        let all = match args.get("all") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(v)) => *v,
            Some(_) => return Err(HostError("tool_arguments_invalid")),
        };
        if !all || args.get("paths").is_some_and(|v| !v.is_null()) {
            commit_paths(&args)?;
        }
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

struct CommitFailure {
    stage: &'static str,
    code: &'static str,
    exit_code: Option<i32>,
    cause: String,
    retryable: bool,
    hint: &'static str,
}

impl CommitFailure {
    fn new(
        stage: &'static str,
        code: &'static str,
        exit_code: Option<i32>,
        cause: impl Into<String>,
        retryable: bool,
        hint: &'static str,
    ) -> Self {
        Self {
            stage,
            code,
            exit_code,
            cause: cause.into(),
            retryable,
            hint,
        }
    }
}

impl TaskCommit {
    fn run(
        &self,
        cancel: &CancellationToken,
        port: &EffectAdmission,
        runtime: &tokio::runtime::Handle,
        call: &ProviderCall,
    ) -> EffectOutcome {
        let home = &self.provider.adapter.data_home;
        let result = (|| -> Result<Value, CommitFailure> {
            let common = self.provider.path("repoCommonDir").map_err(|e| {
                CommitFailure::new(
                    "worktree_resolve",
                    e.0,
                    None,
                    "missing repoCommonDir in worktree binding",
                    false,
                    "Verify the bound managed worktree via matter_diagnostics.",
                )
            })?;
            let _locked = self.provider.adapter.common_lock(common).map_err(|error| {
                CommitFailure::new(
                    "preflight",
                    error.code,
                    None,
                    format!("git common-dir lock unavailable: {}", error.code),
                    true,
                    "Another Git write is in progress on this repository; retry shortly.",
                )
            })?;
            self.provider.check_tree().map_err(|e| {
                CommitFailure::new(
                    "worktree_resolve",
                    e.0,
                    None,
                    format!("worktree preflight failed: {}", e.0),
                    e.0 == "worktree_git_operation_pending",
                    "Inspect worktree state and ensure no rebase/merge/lock is pending.",
                )
            })?;
            let tree = self.provider.path("executionRoot").map_err(|e| {
                CommitFailure::new(
                    "worktree_resolve",
                    e.0,
                    None,
                    "missing executionRoot in worktree binding",
                    false,
                    "Verify the bound managed worktree via matter_diagnostics.",
                )
            })?;
            let paths = if self.args["all"].as_bool() == Some(true)
                && self.args.get("paths").is_none_or(Value::is_null)
            {
                discover_dirty_worktree_paths(tree).map_err(|e| {
                    CommitFailure::new(
                        "preflight",
                        e.0,
                        None,
                        "no valid uncommitted task-local paths found (or >32/protected paths)",
                        false,
                        "Inspect git status and ensure 1-32 non-sensitive modified files exist inside the worktree.",
                    )
                })?
            } else {
                commit_paths(&self.args).map_err(|e| {
                    CommitFailure::new(
                        "preflight",
                        e.0,
                        None,
                        "one or more paths are invalid or protected",
                        false,
                        "Pass 1-32 relative non-sensitive paths inside the task worktree.",
                    )
                })?
            };
            let before = resolve_commit(tree, "HEAD").ok_or_else(|| {
                CommitFailure::new(
                    "worktree_resolve",
                    "worktree_identity_mismatch",
                    None,
                    "failed to resolve HEAD commit in bound worktree",
                    false,
                    "Verify the task worktree has a valid HEAD commit.",
                )
            })?;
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
                .map_err(|err| {
                    CommitFailure::new(
                        "git_stage",
                        "worktree_git_index_unavailable",
                        None,
                        format!("git diff --cached failed: {err:?}"),
                        false,
                        "Check git index integrity in the task worktree.",
                    )
                })
            };
            if !staged()?.is_empty() {
                return Err(CommitFailure::new(
                    "git_stage",
                    "worktree_git_index_not_empty",
                    None,
                    "worktree git index already contains staged entries",
                    false,
                    "Unstage pre-existing index changes or check git_query status before committing.",
                ));
            }
            if cancel.is_cancelled() {
                return Err(CommitFailure::new(
                    "preflight",
                    "CANCELLED",
                    None,
                    "operation cancelled before commit",
                    false,
                    "The turn was cancelled.",
                ));
            }
            runtime.block_on(port.check()).map_err(|e| {
                CommitFailure::new(
                    "approval_gate",
                    e.0,
                    None,
                    format!("execution admission check failed: {}", e.0),
                    false,
                    "Verify host lease and approval validity.",
                )
            })?;
            let git_add = ["--literal-pathspecs", "add", "--all", "--"]
                .into_iter()
                .chain(paths.iter().map(String::as_str))
                .collect::<Vec<_>>();
            let dir = tempfile::tempdir_in(home).map_err(|e| {
                CommitFailure::new(
                    "git_stage",
                    "worktree_git_index_unavailable",
                    None,
                    format!("failed to create staging tempdir: {e}"),
                    true,
                    "Check local disk space and permissions in data home.",
                )
            })?;
            let private = dir.path().join("index");
            let git_dir = git_path(tree, "--absolute-git-dir").ok_or_else(|| {
                CommitFailure::new(
                    "worktree_resolve",
                    "worktree_identity_mismatch",
                    None,
                    "failed to resolve --absolute-git-dir for worktree",
                    false,
                    "Verify the bound worktree .git metadata.",
                )
            })?;
            let index = git_dir.join("index");
            let original_index = fs::read(&index).map_err(|e| {
                CommitFailure::new(
                    "git_stage",
                    "worktree_git_index_unavailable",
                    None,
                    format!("failed to read worktree git index: {e}"),
                    false,
                    "Verify the worktree git index file exists and is readable.",
                )
            })?;
            if !index.symlink_metadata().is_ok_and(|meta| meta.is_file()) || !staged()?.is_empty() {
                return Err(CommitFailure::new(
                    "git_stage",
                    "worktree_git_index_not_empty",
                    None,
                    "worktree git index became dirty or non-regular before staging",
                    false,
                    "Ensure no concurrent git add/staging is modifying the worktree.",
                ));
            }
            let branch = local_checkout_git(tree, &["symbolic-ref", "HEAD"]).map_err(|e| {
                CommitFailure::new(
                    "worktree_resolve",
                    "worktree_identity_mismatch",
                    None,
                    format!("HEAD is detached or symbolic-ref failed: {e:?}"),
                    false,
                    "Keep the worktree on its bound task branch.",
                )
            })?;
            let expected_branch = self.provider.binding["branch"].as_str().ok_or_else(|| {
                CommitFailure::new(
                    "worktree_resolve",
                    "worktree_identity_mismatch",
                    None,
                    "missing bound branch name",
                    false,
                    "Verify worktree binding metadata.",
                )
            })?;
            if branch != format!("refs/heads/{expected_branch}") {
                return Err(CommitFailure::new(
                    "worktree_resolve",
                    "worktree_identity_mismatch",
                    None,
                    format!(
                        "HEAD branch {branch} does not match bound refs/heads/{expected_branch}"
                    ),
                    false,
                    "Switch back to the bound task branch before committing.",
                ));
            }
            let private_objects = dir.path().join("objects");
            let shared_objects = common.join("objects");
            fs::create_dir(&private_objects).map_err(|e| {
                CommitFailure::new(
                    "git_stage",
                    "worktree_git_candidate_unavailable",
                    None,
                    format!("failed to create private object overlay: {e}"),
                    true,
                    "Check local disk space and permissions.",
                )
            })?;
            if shared_objects.canonicalize().as_deref().ok() != Some(shared_objects.as_path()) {
                return Err(CommitFailure::new(
                    "worktree_resolve",
                    "worktree_git_candidate_unavailable",
                    None,
                    "shared git objects directory canonical path drifted",
                    false,
                    "Inspect repository .git/objects path via matter_diagnostics.",
                ));
            }
            let environment = GitEnvironment {
                publish: false,
                index: Some(&private),
                object_overlay: Some((&private_objects, &shared_objects)),
            };
            let private_git = |stage: &'static str,
                               args: &[&str]|
             -> Result<String, CommitFailure> {
                let output = local_checkout_output_with_environment(tree, args, environment)
                    .map_err(|e| {
                        CommitFailure::new(
                            stage,
                            "worktree_git_candidate_unavailable",
                            None,
                            format!(
                                "failed to spawn git {}: {e}",
                                args.first().copied().unwrap_or("")
                            ),
                            false,
                            "Ensure git is available and the worktree is intact.",
                        )
                    })?;
                if !output.status.success() {
                    let exit_code = output.status.code();
                    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    let detail = if !stderr.is_empty() {
                        stderr
                    } else if !stdout.is_empty() {
                        stdout
                    } else {
                        format!(
                            "git {} exited with status {:?}",
                            args.first().copied().unwrap_or(""),
                            exit_code
                        )
                    };
                    return Err(CommitFailure::new(
                        stage,
                        "worktree_git_candidate_unavailable",
                        exit_code,
                        detail,
                        false,
                        "Inspect the git stderr returned here (or via matter_diagnostics) and fix the path/tree issue.",
                    ));
                }
                git_result(output).map_err(|e| {
                    CommitFailure::new(
                        stage,
                        "worktree_git_candidate_unavailable",
                        None,
                        format!("git output decode failed: {e}"),
                        false,
                        "Inspect git stderr via matter_diagnostics.",
                    )
                })
            };
            private_git("git_stage", &["read-tree", &before])?;
            let base_tree = private_git("git_stage", &["write-tree"])?;
            private_git("git_stage", &git_add)?;
            let candidate = private_git("git_stage", &["write-tree"])?;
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
            let owner = port.execution_owner().ok_or_else(|| {
                CommitFailure::new(
                    "approval_gate",
                    "execution_admission_closed",
                    None,
                    "execution admission closed before PreCommit hook",
                    false,
                    "Retry in a fresh authorized turn.",
                )
            })?;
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
            .map_err(|code| {
                CommitFailure::new(
                    "approval_gate",
                    code,
                    None,
                    format!("PreCommit lifecycle hook rejected commit: {code}"),
                    false,
                    "Remove secrets or hook-blocked content before committing.",
                )
            })?;
            self.provider.check_tree().map_err(|e| {
                CommitFailure::new(
                    "worktree_resolve",
                    e.0,
                    None,
                    format!("worktree changed after hook scan: {}", e.0),
                    true,
                    "Ensure no concurrent git operation is running on this worktree.",
                )
            })?;
            private_git("git_stage", &git_add)?;
            if private_git("git_stage", &["write-tree"])? != candidate {
                return Err(CommitFailure::new(
                    "git_stage",
                    "worktree_git_candidate_changed",
                    None,
                    "working tree files changed during commit staging",
                    true,
                    "Retry commit_task_changes once edits have settled.",
                ));
            }
            let commit = private_git(
                "git_commit_exec",
                &["commit-tree", &candidate, "-p", &before, "-m", message],
            )?;
            if !valid_oid(&commit) {
                return Err(CommitFailure::new(
                    "git_commit_exec",
                    "worktree_git_candidate_unavailable",
                    None,
                    format!("commit-tree returned invalid object id: {commit}"),
                    false,
                    "Inspect git repository health via matter_diagnostics.",
                ));
            }
            runtime.block_on(port.check()).map_err(|e| {
                CommitFailure::new(
                    "approval_gate",
                    e.0,
                    None,
                    format!("execution admission lost before index lock: {}", e.0),
                    false,
                    "Verify lease and approval state.",
                )
            })?;
            let mut lock = tempfile::NamedTempFile::new_in(&git_dir).map_err(|e| {
                CommitFailure::new(
                    "git_commit_exec",
                    "worktree_git_index_unavailable",
                    None,
                    format!("failed to create temporary index lock file: {e}"),
                    true,
                    "Check permissions and disk space in the worktree git dir.",
                )
            })?;
            io::copy(
                &mut fs::File::open(&private).map_err(|e| {
                    CommitFailure::new(
                        "git_commit_exec",
                        "worktree_git_index_unavailable",
                        None,
                        format!("failed to open private index: {e}"),
                        false,
                        "Retry commit_task_changes.",
                    )
                })?,
                &mut lock,
            )
            .map_err(|e| {
                CommitFailure::new(
                    "git_commit_exec",
                    "worktree_git_index_unavailable",
                    None,
                    format!("failed to copy private index to lock file: {e}"),
                    false,
                    "Retry commit_task_changes.",
                )
            })?;
            lock.as_file().sync_all().map_err(|e| {
                CommitFailure::new(
                    "git_commit_exec",
                    "worktree_git_index_unavailable",
                    None,
                    format!("failed to sync temporary index lock file: {e}"),
                    true,
                    "Check local disk health and retry.",
                )
            })?;
            let index_lock = git_dir.join("index.lock");
            let lock = lock
                .into_temp_path()
                .persist_noclobber(&index_lock)
                .map(|()| IndexLock(index_lock))
                .map_err(|e| {
                    CommitFailure::new(
                        "git_commit_exec",
                        "worktree_git_operation_pending",
                        None,
                        format!("failed to acquire git index.lock: {e}"),
                        true,
                        "Another git process holds index.lock; wait briefly and retry.",
                    )
                })?;
            if !verify_binding(&self.provider.binding)
                || fs::read(&index).ok().as_ref() != Some(&original_index)
                || local_checkout_git(tree, &["symbolic-ref", "HEAD"])
                    .ok()
                    .as_ref()
                    != Some(&branch)
                || resolve_commit(tree, "HEAD").as_ref() != Some(&before)
            {
                return Err(CommitFailure::new(
                    "git_commit_exec",
                    "worktree_git_candidate_changed",
                    None,
                    "worktree HEAD, branch, or index changed concurrently before commit publish",
                    true,
                    "Retry commit_task_changes once concurrent worktree edits stop.",
                ));
            }
            runtime.block_on(port.check()).map_err(|e| {
                CommitFailure::new(
                    "approval_gate",
                    e.0,
                    None,
                    format!("execution admission lost before object publish: {}", e.0),
                    false,
                    "Verify lease and retry if needed.",
                )
            })?;
            if cancel.is_cancelled() {
                return Err(CommitFailure::new(
                    "git_commit_exec",
                    "CANCELLED",
                    None,
                    "operation cancelled before publishing git objects",
                    false,
                    "The turn was cancelled.",
                ));
            }
            publish_loose_objects(&private_objects, &shared_objects).map_err(|e| {
                CommitFailure::new(
                    "git_commit_exec",
                    "worktree_git_object_publish_failed",
                    None,
                    format!("failed to promote git loose objects into shared store: {e}"),
                    false,
                    "Check shared .git/objects permissions and disk space.",
                )
            })?;
            runtime.block_on(port.check()).map_err(|e| {
                CommitFailure::new(
                    "approval_gate",
                    e.0,
                    None,
                    format!("execution admission lost before update-ref: {}", e.0),
                    false,
                    "Verify lease before retrying.",
                )
            })?;
            if cancel.is_cancelled() {
                return Err(CommitFailure::new(
                    "git_commit_exec",
                    "CANCELLED",
                    None,
                    "operation cancelled before update-ref",
                    false,
                    "The turn was cancelled.",
                ));
            }
            let update_out = local_checkout_output_with_environment(
                tree,
                &[
                    "update-ref",
                    "-m",
                    "Peer task commit",
                    &branch,
                    &commit,
                    &before,
                ],
                GitEnvironment {
                    publish: true,
                    index: None,
                    object_overlay: None,
                },
            )
            .map_err(|e| {
                CommitFailure::new(
                    "git_commit_exec",
                    "execution_outcome_unknown",
                    None,
                    format!("failed to spawn git update-ref: {e}"),
                    false,
                    "Inspect git HEAD via git_query or matter_diagnostics before retrying.",
                )
            })?;
            if !update_out.status.success() {
                let stderr = String::from_utf8_lossy(&update_out.stderr)
                    .trim()
                    .to_owned();
                return Err(CommitFailure::new(
                    "git_commit_exec",
                    "execution_outcome_unknown",
                    update_out.status.code(),
                    if stderr.is_empty() {
                        format!("git update-ref exited with {:?}", update_out.status.code())
                    } else {
                        stderr
                    },
                    false,
                    "Inspect git HEAD via git_query or matter_diagnostics before retrying.",
                ));
            }
            lock.install(&index).map_err(|e| {
                CommitFailure::new(
                    "receipt_settle",
                    e.0,
                    None,
                    "failed to atomically rename index.lock onto git index after update-ref",
                    false,
                    "Inspect git status and HEAD via git_query or matter_diagnostics.",
                )
            })?;
            if self.provider.check_tree().is_err()
                || resolve_commit(tree, "HEAD").as_ref() != Some(&commit)
            {
                return Err(CommitFailure::new(
                    "receipt_settle",
                    "execution_outcome_unknown",
                    None,
                    "post-commit HEAD verification did not match published commit SHA",
                    false,
                    "Inspect git HEAD and worktree state via matter_diagnostics.",
                ));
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
            Err(failure) => {
                let redacted_cause =
                    peer_store::matter::diagnostics::redact_diagnostic_text(&failure.cause);
                let op_id = call.tool_call_id().to_owned();
                let workspace_id = if !self.provider.workspace_id.is_empty() {
                    self.provider.workspace_id.clone()
                } else {
                    "unknown".into()
                };
                peer_store::matter::diagnostics::append_fail_open(
                    home,
                    &peer_store::matter::diagnostics::DiagnosticRecord {
                        ts: peer_store::matter::diagnostics::now_rfc3339(),
                        workspace_id,
                        operation_id: op_id.clone(),
                        matter_id: self.provider.matter_id.clone(),
                        run_id: Some(self.provider.run_id.clone()),
                        tool: "commit_task_changes".into(),
                        stage: failure.stage.into(),
                        error_code: failure.code.into(),
                        exit_code: failure.exit_code,
                        redacted_cause: redacted_cause.clone(),
                        retryable: failure.retryable,
                        actionable_hint: failure.hint.into(),
                    },
                );
                let mut outcome = if failure.code == "execution_outcome_unknown" {
                    EffectOutcome::failed("execution_outcome_unknown")
                } else {
                    EffectOutcome::not_dispatched(failure.code)
                };
                outcome.output = json!({
                    "ok": false,
                    "operationId": op_id,
                    "matterId": self.provider.matter_id,
                    "runId": self.provider.run_id,
                    "stage": failure.stage,
                    "errorCode": failure.code,
                    "exitCode": failure.exit_code,
                    "redactedStderrOrCause": redacted_cause,
                    "retryable": failure.retryable,
                    "actionableHint": failure.hint,
                    "diagnosticsRecorded": true,
                });
                outcome
            }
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

    #[test]
    fn r46_discover_dirty_worktree_paths_collects_modified_and_untracked_and_rejects_sensitive() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}", out);
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Peer Test"]);
        git(&["config", "user.email", "peer@example.test"]);
        std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
        git(&["add", "a.rs"]);
        git(&["commit", "-q", "-m", "init"]);

        // Modify tracked file + add untracked file -> both discovered cleanly.
        std::fs::write(dir.path().join("a.rs"), "fn a() { 1 }\n").unwrap();
        std::fs::write(dir.path().join("b.rs"), "fn b() {}\n").unwrap();
        let mut paths = discover_dirty_worktree_paths(dir.path()).unwrap();
        paths.sort();
        assert_eq!(paths, vec!["a.rs".to_owned(), "b.rs".to_owned()]);

        // Sensitive `.env` file must be rejected even under `--all`.
        std::fs::write(dir.path().join(".env"), "SECRET=1\n").unwrap();
        assert!(discover_dirty_worktree_paths(dir.path()).is_err());
    }
}
