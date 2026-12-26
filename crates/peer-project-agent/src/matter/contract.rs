use super::*;
pub(super) use peer_protocol::projection::{
    AccessMode, DeliveryContract, TaskKind, WorkspaceBinding,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExecutionMode {
    ReadOnlyResearch,
    Write,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Isolation {
    None,
    Auto,
    Worktree,
}
impl Isolation {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Auto => "auto",
            Self::Worktree => "worktree",
        }
    }
    pub fn parse_compat(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" | "in_place" | "shared_workspace" => Some(Self::None),
            "auto" => Some(Self::Auto),
            "worktree" | "git_worktree" => Some(Self::Worktree),
            _ => None,
        }
    }
}
fn unique<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeSet<String>, D::Error> {
    let values = Vec::<String>::deserialize(d)?;
    let n = values.len();
    let set: BTreeSet<_> = values.into_iter().collect();
    if set.len() != n {
        return Err(serde::de::Error::custom("duplicate capability"));
    }
    Ok(set)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionContract {
    #[serde(
        default,
        rename = "schemaVersion",
        skip_serializing_if = "Option::is_none"
    )]
    pub schema_version: Option<u8>,
    #[serde(default, rename = "taskKind", skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<TaskKind>,
    #[serde(
        default,
        rename = "accessMode",
        skip_serializing_if = "Option::is_none"
    )]
    pub access_mode: Option<AccessMode>,
    #[serde(
        default,
        rename = "workspaceBinding",
        skip_serializing_if = "Option::is_none"
    )]
    pub workspace_binding: Option<WorkspaceBinding>,
    #[serde(default, rename = "legacyCompat", skip_serializing_if = "is_false")]
    pub legacy_compat: bool,
    #[serde(
        default,
        rename = "deliveryContract",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "required_delivery"
    )]
    pub delivery_contract: Option<DeliveryContract>,
    pub(super) execution_mode: ExecutionMode,
    pub read_only: bool,
    pub kind: String,
    pub(super) isolation: Isolation,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub target_repo: Option<String>,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub base_ref: Option<String>,
    #[serde(deserialize_with = "unique")]
    pub capability_ceiling: BTreeSet<String>,
    pub grant_origin: String,
}
pub(super) fn required_delivery<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<DeliveryContract>, D::Error> {
    DeliveryContract::deserialize(d).map(Some)
}
impl ExecutionContract {
    pub fn effective_schema_version(&self) -> u8 {
        self.schema_version.unwrap_or(1)
    }
    pub fn effective_task_kind(&self) -> TaskKind {
        self.task_kind
            .or_else(|| TaskKind::parse_compat(&self.kind))
            .unwrap_or(if self.read_only {
                TaskKind::Research
            } else {
                TaskKind::General
            })
    }
    pub fn effective_access_mode(&self) -> AccessMode {
        self.access_mode.unwrap_or(if self.read_only {
            AccessMode::ReadOnly
        } else {
            AccessMode::WorkspaceWrite
        })
    }
    pub fn effective_workspace_binding(&self) -> WorkspaceBinding {
        self.workspace_binding.unwrap_or(match self.isolation {
            Isolation::Worktree => WorkspaceBinding::GitWorktree,
            Isolation::None | Isolation::Auto => WorkspaceBinding::InPlace,
        })
    }
    pub(crate) fn resolve_binding(&mut self, binding: &Value) {
        self.target_repo = binding["repoKey"].as_str().map(str::to_owned);
        self.base_ref = binding["baselineCommit"].as_str().map(str::to_owned);
        let is_worktree = binding["executionIsolation"] == "worktree";
        self.isolation = if is_worktree {
            Isolation::Worktree
        } else {
            Isolation::None
        };
        self.workspace_binding = Some(if is_worktree {
            WorkspaceBinding::GitWorktree
        } else {
            WorkspaceBinding::InPlace
        });
        self.access_mode = Some(if self.read_only {
            AccessMode::ReadOnly
        } else {
            AccessMode::WorkspaceWrite
        });
        self.task_kind = Some(self.effective_task_kind());
        if self.effective_schema_version() < 2 {
            self.schema_version = Some(2);
        }
        self.delivery_contract = Some(self.delivery());
    }
    pub fn delivery(&self) -> DeliveryContract {
        self.delivery_contract.unwrap_or_else(|| {
            if self.read_only {
                DeliveryContract::ResearchReport
            } else if self.isolation == Isolation::None
                || self.workspace_binding == Some(WorkspaceBinding::InPlace)
                || matches!(
                    self.effective_task_kind(),
                    TaskKind::General | TaskKind::Ops
                )
            {
                DeliveryContract::ConditionalFix
            } else {
                DeliveryContract::CodePatch
            }
        })
    }
    pub fn validate_delivery(&self, managed: bool) -> Result<()> {
        if self.isolation == Isolation::Worktree && !managed {
            return Err(MatterError::Rejected(
                "delivery_requires_authorized_worktree",
            ));
        }
        match self.delivery() {
            DeliveryContract::ResearchReport => {
                if self.read_only {
                    Ok(())
                } else {
                    Err(MatterError::Rejected("research_report_requires_read_only"))
                }
            }
            DeliveryContract::ConditionalFix => {
                if self.read_only || self.isolation != Isolation::Worktree || managed {
                    Ok(())
                } else {
                    Err(MatterError::Rejected(
                        "delivery_requires_authorized_worktree",
                    ))
                }
            }
            DeliveryContract::CodePatch => {
                if !self.read_only && managed && self.isolation != Isolation::None {
                    Ok(())
                } else {
                    Err(MatterError::Rejected(
                        "delivery_requires_authorized_worktree",
                    ))
                }
            }
        }
    }

    pub fn mode(&self) -> &'static str {
        if self.read_only {
            "read_only_research"
        } else {
            "write"
        }
    }
    pub fn root_orthogonal(
        task_kind: TaskKind,
        access_mode: AccessMode,
        workspace_binding: WorkspaceBinding,
        delivery_contract: DeliveryContract,
        operation: &str,
    ) -> Result<Self> {
        let read_only = access_mode == AccessMode::ReadOnly;
        let isolation = match workspace_binding {
            WorkspaceBinding::InPlace => Isolation::None,
            WorkspaceBinding::GitWorktree => Isolation::Worktree,
        };
        Ok(Self {
            schema_version: Some(2),
            task_kind: Some(task_kind),
            access_mode: Some(access_mode),
            workspace_binding: Some(workspace_binding),
            legacy_compat: false,
            delivery_contract: Some(delivery_contract),
            execution_mode: if read_only {
                ExecutionMode::ReadOnlyResearch
            } else {
                ExecutionMode::Write
            },
            read_only,
            kind: task_kind.as_str().to_owned(),
            isolation,
            target_repo: None,
            base_ref: None,
            capability_ceiling: BTreeSet::new(),
            grant_origin: format!("dispatch:{}", crate::sha256_json(&json!(operation))),
        })
    }
    pub fn root(read_only: bool, isolation: &str, operation: &str) -> Result<Self> {
        let parsed_isolation =
            Isolation::parse_compat(isolation).ok_or(MatterError::Rejected("invalid_isolation"))?;
        let access_mode = if read_only {
            AccessMode::ReadOnly
        } else {
            AccessMode::WorkspaceWrite
        };
        let workspace_binding = match parsed_isolation {
            Isolation::Worktree => Some(WorkspaceBinding::GitWorktree),
            Isolation::None => Some(WorkspaceBinding::InPlace),
            Isolation::Auto => {
                if read_only {
                    Some(WorkspaceBinding::InPlace)
                } else {
                    None
                }
            }
        };
        let task_kind = if read_only {
            TaskKind::Research
        } else if parsed_isolation == Isolation::None {
            TaskKind::General
        } else {
            TaskKind::Code
        };
        let delivery_contract = if read_only {
            DeliveryContract::ResearchReport
        } else if parsed_isolation == Isolation::None {
            DeliveryContract::ConditionalFix
        } else {
            DeliveryContract::CodePatch
        };
        Ok(Self {
            schema_version: Some(2),
            task_kind: Some(task_kind),
            access_mode: Some(access_mode),
            workspace_binding,
            legacy_compat: false,
            delivery_contract: Some(delivery_contract),
            execution_mode: if read_only {
                ExecutionMode::ReadOnlyResearch
            } else {
                ExecutionMode::Write
            },
            read_only,
            kind: task_kind.as_str().to_owned(),
            isolation: parsed_isolation,
            target_repo: None,
            base_ref: None,
            capability_ceiling: BTreeSet::new(),
            grant_origin: format!("dispatch:{}", crate::sha256_json(&json!(operation))),
        })
    }
}
pub(super) struct ValidatedContract(ExecutionContract);
impl ValidatedContract {
    pub fn get(&self) -> &ExecutionContract {
        &self.0
    }
}
pub(super) enum ContractRequest {
    Dispatch(ExecutionContract),
    Inherit,
    Narrow {
        drop_capabilities: Vec<String>,
        force_read_only: bool,
    },
}
pub(super) fn build_contract(
    parent: Option<&ExecutionContract>,
    request: ContractRequest,
    holds_lease: bool,
) -> Result<ValidatedContract> {
    let invalid = || MatterError::Rejected("invalid_execution_contract");
    let mut c = match (parent, request) {
        (None, ContractRequest::Dispatch(c)) => c,
        (Some(c), ContractRequest::Inherit) => c.clone(),
        (
            Some(c),
            ContractRequest::Narrow {
                drop_capabilities,
                force_read_only,
            },
        ) => {
            let mut next = c.clone();
            for id in drop_capabilities {
                if !next.capability_ceiling.remove(&id) {
                    return Err(invalid());
                }
            }
            if force_read_only {
                next.read_only = true;
                next.execution_mode = ExecutionMode::ReadOnlyResearch;
                next.access_mode = Some(AccessMode::ReadOnly);
                next.workspace_binding = Some(WorkspaceBinding::InPlace);
                next.isolation = Isolation::None;
                next.target_repo = None;
                next.base_ref = None;
                next.delivery_contract = Some(DeliveryContract::ResearchReport);
                next.task_kind = Some(TaskKind::Research);
                next.kind = "research".into();
            }
            next
        }
        _ => return Err(invalid()),
    };
    if !holds_lease
        || c.read_only != (c.execution_mode == ExecutionMode::ReadOnlyResearch)
        || c.access_mode
            .is_some_and(|mode| (mode == AccessMode::ReadOnly) != c.read_only)
        || TaskKind::parse_compat(&c.kind).is_none()
        || !c
            .grant_origin
            .strip_prefix("dispatch:")
            .or_else(|| c.grant_origin.strip_prefix("upgrade:"))
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        || c.base_ref.as_ref().is_some_and(|s| {
            !matches!(s.len(), 40 | 64) || !s.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err(invalid());
    }
    if c.task_kind.is_none() {
        c.task_kind = TaskKind::parse_compat(&c.kind);
    }
    if c.access_mode.is_none() {
        c.access_mode = Some(c.effective_access_mode());
    }
    if c.workspace_binding.is_none() && c.isolation != Isolation::Auto {
        c.workspace_binding = Some(c.effective_workspace_binding());
    }
    if c.read_only {
        c.capability_ceiling.clear()
    }
    Ok(ValidatedContract(c))
}
#[test]
fn readonly_inheritance() {
    let c = ExecutionContract::root(true, "none", "dispatch").unwrap();
    let next = build_contract(Some(&c), ContractRequest::Inherit, true).unwrap();
    assert!(next.get().read_only);
    assert!(build_contract(Some(&c), ContractRequest::Dispatch(c.clone()), true).is_err());
    let mut wire = json!(c);
    wire["capability_ceiling"] = json!(["write", "write"]);
    assert!(serde_json::from_value::<ExecutionContract>(wire).is_err());
}

pub(crate) const REPORT_FORMAT: &str = "Write report.md in clear, concise Markdown. Summarize the scope, objective actions/evidence observed, key findings or results, and any uncovered gaps directly in natural Markdown (do not append a JSON manifest block). For in-place general, ops, or research tasks: complete the requested work directly in the workspace without creating unnecessary git commits. Only when running in an isolated managed git worktree with code changes should you commit cleanly before submitting via \"$PEER_CLI_BIN\" matter commit --all --message \"<summary>\" --json (or the host-managed commit_task_changes tool when mounted; avoid raw git add/commit in sandboxed shells; zero commits is valid when no code change is needed). Write any temporary scratch artifacts inside \"$PEER_WORKER_SCRATCH_DIR\" when provided.";

#[test]
fn delivery_admission_matrix() {
    for delivery in [
        DeliveryContract::ResearchReport,
        DeliveryContract::ConditionalFix,
        DeliveryContract::CodePatch,
    ] {
        for read in [true, false] {
            for managed in [true, false] {
                let mut c =
                    ExecutionContract::root(read, if managed { "worktree" } else { "none" }, "op")
                        .unwrap();
                c.delivery_contract = Some(delivery);
                let allowed = match delivery {
                    DeliveryContract::ResearchReport => read,
                    DeliveryContract::ConditionalFix => true,
                    DeliveryContract::CodePatch => !read && managed,
                };
                assert_eq!(
                    c.validate_delivery(managed).is_ok(),
                    allowed,
                    "delivery={delivery:?} read={read} managed={managed}"
                );
            }
        }
    }
    let mut unbacked_worktree = ExecutionContract::root(false, "worktree", "op").unwrap();
    unbacked_worktree.delivery_contract = Some(DeliveryContract::ConditionalFix);
    assert!(matches!(
        unbacked_worktree.validate_delivery(false),
        Err(MatterError::Rejected(
            "delivery_requires_authorized_worktree"
        ))
    ));
}

#[test]
fn narrowing_clears_git_binding() {
    let mut c = ExecutionContract::root(false, "worktree", "old").unwrap();
    c.target_repo = Some("nested".into());
    c.base_ref = Some("main".into());
    let next = build_contract(
        Some(&c),
        ContractRequest::Narrow {
            drop_capabilities: vec![],
            force_read_only: true,
        },
        true,
    )
    .unwrap();
    assert!(next.get().target_repo.is_none() && next.get().base_ref.is_none());
}
