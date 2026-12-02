//! Durable pre-state and stop observations for host-managed Git mutations.
use super::*;
use peer_protocol::WorktreeResourceAction;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WorktreeOperationIntent {
    Prepare { base: String, target_branch: String },
    Handoff { before: String, incoming: String },
    Cleanup { before: String },
}

impl WorktreeOperationIntent {
    fn action(&self) -> WorktreeResourceAction {
        match self {
            Self::Prepare { .. } => WorktreeResourceAction::Prepare,
            Self::Handoff { .. } => WorktreeResourceAction::Handoff,
            Self::Cleanup { .. } => WorktreeResourceAction::Cleanup,
        }
    }

    fn validate(&self) -> Result<(), ResourceError> {
        let commits: &[&str] = match self {
            Self::Prepare { base, .. } => &[base],
            Self::Handoff { before, incoming } => &[before, incoming],
            Self::Cleanup { before } => &[before],
        };
        if commits.iter().all(|sha| {
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            Ok(())
        } else {
            Err(ResourceError::Invalid)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeReconciliation {
    Unchanged,
    Completed,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WorktreeDispatch {
    intent: WorktreeOperationIntent,
    stopped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reconciled: Option<WorktreeReconciliation>,
}

impl WorktreeDispatch {
    pub(super) fn check(
        &self,
        owner: &ExecutionResourceOwner,
        phase: Phase,
    ) -> Result<(), ResourceError> {
        self.intent.validate()?;
        if !matches!(owner, ExecutionResourceOwner::WorktreeManagement { action, .. } if *action == self.intent.action())
            || phase == Phase::Active
            || (self.stopped && phase == Phase::Dispatched)
            || (self.reconciled.is_some() && (!self.stopped || phase != Phase::Released))
        {
            return Err(ResourceError::Invalid);
        }
        Ok(())
    }
}

pub struct StoppedWorktreeClaim {
    token: OwnedResourceClaim,
    dispatch: WorktreeDispatch,
}

impl StoppedWorktreeClaim {
    pub fn intent(&self) -> &WorktreeOperationIntent {
        &self.dispatch.intent
    }
}

fn same_operation(a: &ExecutionResourceOwner, b: &ExecutionResourceOwner) -> bool {
    match (a, b) {
        (
            ExecutionResourceOwner::WorktreeManagement {
                action: a,
                operation_id: id,
                checkout,
                repo_common_dir,
                branch,
                ..
            },
            ExecutionResourceOwner::WorktreeManagement {
                action: b,
                operation_id: other_id,
                checkout: other_checkout,
                repo_common_dir: other_common,
                branch: other_branch,
                ..
            },
        ) => {
            a == b
                && id == other_id
                && checkout == other_checkout
                && repo_common_dir == other_common
                && branch == other_branch
        }
        _ => false,
    }
}

fn check_common_dir(record: &Record) -> Result<(), ResourceError> {
    let expected = record
        .resources
        .iter()
        .find(|scope| scope.resource_ref.starts_with("git-common-dir:"))
        .ok_or(ResourceError::ClaimScope)?;
    let path = expected
        .resource_ref
        .strip_prefix("git-common-dir:")
        .ok_or(ResourceError::ClaimScope)?;
    let actual = scopes::git_common_resource(path)?;
    if actual != *expected {
        return Err(ResourceError::ClaimScope);
    }
    Ok(())
}

impl ExecutionResourceStore {
    /// Journal the frozen Git pre-state before starting the mutation.
    pub fn dispatch_worktree(
        &mut self,
        claim: &OwnedResourceClaim,
        intent: WorktreeOperationIntent,
        at: &str,
    ) -> Result<(), ResourceError> {
        intent.validate()?;
        super::super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            if !matches!(record.owner, ExecutionResourceOwner::WorktreeManagement { action, .. } if action == intent.action()) {
                return Err(ResourceError::ClaimScope);
            }
            if record.phase != Phase::Active {
                return Err(ResourceError::ReceiptStale);
            }
            record.admit()?;
            record.phase = Phase::Dispatched;
            record.worktree = Some(WorktreeDispatch { intent, stopped: false, reconciled: None });
            record.updated_at = at.into();
            record.save(c)
        })
    }

    /// Retain every scope and record the host's observation that any spawned
    /// Git command has returned. A process with an unobserved exit stays fenced.
    pub fn retain_stopped_worktree(
        &mut self,
        claim: &OwnedResourceClaim,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            if record.phase != Phase::Dispatched {
                return Err(ResourceError::ReceiptStale);
            }
            record
                .worktree
                .as_mut()
                .ok_or(ResourceError::ClaimScope)?
                .stopped = true;
            record.phase = Phase::RetainedUnknown;
            record.updated_at = at.into();
            record.save(c)
        })
    }

    /// Select only the stopped attempt for this exact operation. Its scopes
    /// remain protected while the management adapter inspects Git state.
    pub fn stopped_worktree(
        &self,
        operation: &ExecutionResourceOwner,
    ) -> Result<Option<StoppedWorktreeClaim>, ResourceError> {
        self.read(|c| {
            let Some(record) = records(c, None)?.into_iter().find(|record| {
                record.phase == Phase::RetainedUnknown
                    && same_operation(operation, &record.owner)
                    && record
                        .worktree
                        .as_ref()
                        .is_some_and(|dispatch| dispatch.stopped)
            }) else {
                return Ok(None);
            };
            check_common_dir(&record)?;
            let dispatch = record.worktree.ok_or(ResourceError::ClaimScope)?;
            Ok(Some(StoppedWorktreeClaim {
                token: OwnedResourceClaim {
                    id: record.id,
                    owner: record.owner,
                },
                dispatch,
            }))
        })
    }

    /// Close the selected generation after the management adapter verifies the
    /// frozen pre-state or the expected completed Git state.
    pub fn reconcile_stopped_worktree(
        &mut self,
        stopped: StoppedWorktreeClaim,
        outcome: WorktreeReconciliation,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, &stopped.token)?;
            if record.phase != Phase::RetainedUnknown
                || record.worktree.as_ref() != Some(&stopped.dispatch)
            {
                return Err(ResourceError::ReceiptStale);
            }
            check_common_dir(&record)?;
            let mut dispatch = stopped.dispatch;
            dispatch.reconciled = Some(outcome);
            record.worktree = Some(dispatch);
            record.phase = Phase::Released;
            record.updated_at = at.into();
            record.save(c)
        })
    }
}
