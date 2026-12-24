//! Ordinary live authority. A persisted decision is audit, never a reusable grant.
use super::goal_intake::GoalIntake;
use super::*;
use crate::{
    capability::{ProviderPermission, ShellRisk},
    hook_policy::HookDecision,
    read_scope::{ReadScopeObservation, ResolvedReadScope},
};
use peer_protocol::vault::{VaultRuleDecision, VaultScopeConstraint};
use peer_store::{
    ApprovalDecision, ApprovalState, ApprovalStore, HostApproval, PolicyStore, ProjectTurnApproval,
};
mod browser_origins;
mod review;
mod vault;
use vault::VaultBinding;

use crate::approval_kernel::is_readonly_diagnostic_kind;

#[derive(Clone, Copy)]
pub(super) struct PermissionCall<'a> {
    pub call: &'a str,
    pub capability: &'a str,
    pub tool: &'a str,
    pub resource_scopes: &'a [peer_protocol::ExecutionResourceScope],
    pub args: &'a Value,
    pub write_scope: Option<&'a Value>,
    pub cwd: Option<&'a Path>,
    pub requires_process_approval: bool,
    pub requires_once_approval: bool,
    pub requires_scoped_approval: bool,
    pub destructive_review: Option<&'static str>,
}
#[derive(Clone)]
pub(super) struct ToolGrant {
    pub facts: Value,
    pub additional: Vec<Value>,
    pub terminal: Option<HostError>,
    pub capability: String,
    pub call: String,
    pub digest: String,
    pub revision: u64,
    pub scopes: Vec<ResolvedReadScope>,
    read_tool: String,
    // Pin identity without granting any extra workspace access.
    dynamic_root: Option<ResolvedReadScope>,
    pub credential_revision: String,
    pub admission: Option<peer_protocol::ConversationToolAdmission>,
    /// The user decision that already admitted a read outside the workspace in
    /// this call. The Git configuration sources of the same call join it.
    pub outside_read_decision: Option<&'static str>,
    readonly_worker_id: Option<String>,
    goal_intake: GoalIntake,
    pub goal_denial: Option<&'static str>,
    pub prompted: bool,
    browser_selection: Option<std::sync::Arc<crate::providers::browser::control::SelectionReview>>,
    vault_binding: Option<VaultBinding>,
    pub(super) related_browser_origins: Vec<peer_store::vault_rules::browser::RelatedOriginGrant>,
    pub read_path_error: Option<HostError>,
}
impl ToolGrant {
    pub(super) fn browser_rule_stamp(&self) -> Option<(String, u64)> {
        self.vault_binding
            .as_ref()?
            .rule
            .as_ref()
            .map(|r| (r.id.clone(), r.revision))
    }
}
struct DecisionContext<'a> {
    risk_level: &'a str,
    reason: &'a str,
    reason_code: &'static str,
    session_key: Option<String>,
    suggested_rule_scope: Option<VaultScopeConstraint>,
}

fn eligible_for_browser_selection(role: Option<&str>, worker: bool, remote: bool) -> bool {
    !worker && !remote && matches!(role, Some("project_agent" | "matter_thread"))
}

fn risk_label(permission: ProviderPermission, risk: Option<ShellRisk>) -> &'static str {
    match permission {
        ProviderPermission::WorkingPlan => "L0_inert",
        ProviderPermission::Read => "L1_local_read",
        ProviderPermission::FileWrite | ProviderPermission::ProjectWrite => "L2_local_write",
        ProviderPermission::Shell | ProviderPermission::External => {
            risk.map_or("L3_external_write", ShellRisk::as_str)
        }
        ProviderPermission::Mcp => "L3_external_write",
        _ => "runtime_governed",
    }
}

fn approval_duration(granted: bool, reason: &str) -> &'static str {
    if !granted {
        "denied"
    } else if reason == "approved_for_tui_session" {
        "session"
    } else {
        "once"
    }
}

/// A bot-owned page or routine revision is `ProjectControl`. Session and full
/// local access already cover that write. Ask-before and restricted access,
/// and every remote, worker, or reissue boundary, still review the revision.
/// Once-only and unsandboxed-process reviews are never included.
fn workspace_revision_preauthorized(
    level: LocalAccessLevel,
    permission: ProviderPermission,
    operation: &PermissionCall<'_>,
    remote: bool,
    worker: bool,
    reissue: bool,
) -> bool {
    !remote
        && !worker
        && !reissue
        && operation.requires_scoped_approval
        && !operation.requires_once_approval
        && !operation.requires_process_approval
        && permission == ProviderPermission::ProjectControl
        && matches!(
            level,
            LocalAccessLevel::SessionLocal | LocalAccessLevel::FullLocal
        )
}

const TASK_COMMIT_REASON: &str = "local_access_level_full_task_commit_unboxed";

#[derive(Clone, Copy)]
struct CommitContext {
    managed_write: bool,
    remote: bool,
    reissue: bool,
    background: bool,
    explorer: bool,
}

fn task_commit_preauthorized(
    level: LocalAccessLevel,
    permission: ProviderPermission,
    operation: &PermissionCall<'_>,
    context: CommitContext,
    hook: HookDecision,
    vault: Option<VaultRuleDecision>,
) -> bool {
    level == LocalAccessLevel::FullLocal
        && permission == ProviderPermission::FileWrite
        && operation.capability == peer_store::vault_rules::TASK_COMMIT_CAPABILITY
        && operation.requires_process_approval
        && !operation.requires_once_approval
        && !operation.requires_scoped_approval
        && operation.destructive_review.is_none()
        && context.managed_write
        && !context.remote
        && !context.reissue
        && !context.background
        && !context.explorer
        && hook == HookDecision::Allow
        && vault.is_none()
}

fn matches_file_instruction(text: &str, operation: &PermissionCall<'_>) -> bool {
    let Some(plan) = operation.write_scope.map(|s| &s["fileReview"]) else {
        return false;
    };
    let Some(items) = plan["items"].as_array().filter(|items| !items.is_empty()) else {
        return false;
    };
    let Some(paths) = items
        .iter()
        .map(|i| i["path"].as_str())
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let text = text
        .strip_prefix("请")
        .unwrap_or(text)
        .trim_end_matches('。');
    match operation.capability {
        "local.file.trash" if plan["method"] == "trash" => {
            let mut expected = paths;
            expected.sort_unstable();
            text.strip_prefix("把")
                .or_else(|| text.strip_prefix("将"))
                .and_then(|s| s.strip_suffix("移入废纸篓"))
                .is_some_and(|s| {
                    let mut actual = s.split('、').map(str::trim).collect::<Vec<_>>();
                    actual.sort_unstable();
                    actual == expected
                })
        }
        "local.file.write" if plan["method"] == "write" && paths.len() == 1 => {
            let Some(content) = operation.args["content"].as_str() else {
                return false;
            };
            let path = paths[0];
            text == format!("写入 {path}：{content}")
                || text == format!("把「{content}」写入 {path}")
        }
        "local.file.edit"
            if plan["method"] == "write"
                && paths.len() == 1
                && operation.args["replace_all"] != true =>
        {
            let (Some(old), Some(new)) = (
                operation.args["old_string"].as_str(),
                operation.args["new_string"].as_str(),
            ) else {
                return false;
            };
            text == format!("把 {} 中的「{old}」改为「{new}」", paths[0])
        }
        _ => false,
    }
}

fn explicit_review_required(
    operation: &PermissionCall<'_>,
    workspace_revision: bool,
    task_commit: bool,
) -> bool {
    (operation.requires_process_approval && !task_commit)
        || operation.requires_once_approval
        || (operation.requires_scoped_approval && !workspace_revision)
}

fn session_eligible(
    operation: &PermissionCall<'_>,
    force_approval: bool,
    hook: HookDecision,
    vault: Option<VaultRuleDecision>,
) -> bool {
    !operation.requires_process_approval
        && !force_approval
        && hook == HookDecision::Allow
        && vault != Some(VaultRuleDecision::AskFirst)
}

fn admission_reason(
    permission: ProviderPermission,
    level: LocalAccessLevel,
    workspace_revision: bool,
) -> &'static str {
    if permission == ProviderPermission::ShellStop {
        "shell_task_stop_same_scope"
    } else if permission == ProviderPermission::ProjectControl && workspace_revision {
        if level == LocalAccessLevel::FullLocal {
            "local_access_level_full"
        } else {
            "local_access_level_session"
        }
    } else if permission == ProviderPermission::ProjectControl {
        "host_policy_project_control"
    } else if permission == ProviderPermission::ConversationGoal {
        "host_policy_conversation_goal"
    } else if permission == ProviderPermission::WorkingPlan {
        "host_policy_working_plan"
    } else if level == LocalAccessLevel::FullLocal {
        "local_access_level_full"
    } else if permission == ProviderPermission::Read {
        "host_policy_read"
    } else {
        "local_access_level_session"
    }
}

fn automatic(
    level: LocalAccessLevel,
    permission: ProviderPermission,
    risk: Option<ShellRisk>,
    inside: Option<bool>,
) -> bool {
    use crate::approval_kernel::{
        ActionKind, ApprovalContext, ApprovalKernel, ApprovalRequest, ApprovalVerdict, access_tier,
    };
    if matches!(
        permission,
        ProviderPermission::ConversationGoal
            | ProviderPermission::WorkingPlan
            | ProviderPermission::ShellStop
    ) {
        return true;
    }
    if permission == ProviderPermission::External {
        if level == LocalAccessLevel::AskBeforeLocal {
            return matches!(risk, Some(ShellRisk::Inert));
        }
        return matches!(
            level,
            LocalAccessLevel::FullLocal | LocalAccessLevel::SessionLocal
        ) && (level == LocalAccessLevel::FullLocal
            || matches!(
                risk,
                Some(
                    ShellRisk::Inert
                        | ShellRisk::LocalRead
                        | ShellRisk::LocalWrite
                        | ShellRisk::ExternalWrite
                )
            ));
    }
    if permission == ProviderPermission::Shell
        && level != LocalAccessLevel::FullLocal
        && !matches!(
            risk,
            Some(
                ShellRisk::Inert
                    | ShellRisk::LocalRead
                    | ShellRisk::LocalWrite
                    | ShellRisk::ExternalWrite
            )
        )
    {
        return false;
    }
    if level == LocalAccessLevel::FullLocal {
        return true;
    }
    let root = PathBuf::from("/peer-virtual-root");
    let target = if inside == Some(false) {
        PathBuf::from("/peer-virtual-outside/item")
    } else {
        root.join("item")
    };
    let mut ctx = ApprovalContext::new(access_tier(level), false, root.clone());
    ctx.write_roots.push(root.clone());
    let action = match permission {
        ProviderPermission::Read => ActionKind::ReadFile { path: target },
        ProviderPermission::FileWrite => ActionKind::WriteFile {
            path: target,
            is_delete: false,
        },
        ProviderPermission::Shell => {
            if level == LocalAccessLevel::SessionLocal {
                return true;
            }
            ActionKind::RunCommand {
                command: "echo ok".into(),
                cwd: root,
                argv: vec![],
            }
        }
        _ => return false,
    };
    matches!(
        ApprovalKernel.evaluate(&ctx, &ApprovalRequest::new(action)),
        ApprovalVerdict::Allow { .. }
    )
}

fn evaluate_automation_policy(
    policy: &AutomationPermissionPolicy,
    capability: &str,
    permission: ProviderPermission,
    risk: Option<ShellRisk>,
) -> Option<(bool, &'static str)> {
    if matches!(
        permission,
        ProviderPermission::UserInput
            | ProviderPermission::ConversationGoal
            | ProviderPermission::ProjectControl
            | ProviderPermission::ProjectWrite
            | ProviderPermission::WorkingPlan
            | ProviderPermission::ShellStop
    ) {
        return None;
    }
    if permission == ProviderPermission::Shell
        && matches!(risk, Some(ShellRisk::Privileged | ShellRisk::Destructive))
    {
        return Some((false, "automation_high_risk_blocked"));
    }
    if policy
        .blocked_capability_ids
        .iter()
        .any(|id| id == capability)
    {
        return Some((false, "automation_capability_blocked"));
    }
    if policy
        .allowed_capability_ids
        .iter()
        .any(|id| id == capability)
    {
        return Some((true, "automation_grant_allowed"));
    }
    if policy.preset == "observe" {
        return Some((false, "automation_observe_read_only"));
    }
    Some((false, "automation_capability_not_granted"))
}
impl Host<'_> {
    fn session_op_key(
        &self,
        revision: u64,
        capability: &str,
        args: &Value,
    ) -> Result<String, HostError> {
        let key = peer_protocol::permission_operation_key(peer_protocol::PermissionOperation {
            capability_id: capability,
            args,
            conversation_id: Some(&self.identity.conversation_id),
            workspace_path: self.workspace.to_str(),
            session_id: Some(&self.identity.conversation_id),
            plan_id: None,
        })
        .map_err(|_| HostError("permission_arguments_invalid"))?;
        Ok(format!("op:{revision}:{key}"))
    }
    fn session_read_key(&self, revision: u64, capability: &str, canonical_path: &str) -> String {
        format!(
            "read:{revision}:{}:{capability}:{canonical_path}",
            self.identity.conversation_id
        )
    }
    /// "Repeat" for a Git configuration source is remembered for the repository
    /// of that query, not for the one file that happened to be asked first.
    fn git_config_key(&self, revision: u64, capability: &str, repository: &str) -> String {
        format!(
            "git-config:{revision}:{}:{capability}:{repository}",
            self.identity.conversation_id
        )
    }
    pub(super) fn validate_grant(&self, grant: &ToolGrant, args: &Value) -> Result<(), HostError> {
        if peer_protocol::browser::BrowserCapability::from_id(&grant.capability).is_some() {
            self.authority()?;
            if !self.store.browser_source_matches(&self.expected)? {
                return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
            }
        } else {
            self.source_current()?;
        }
        self.check_delegated_action_gate()?;
        self.validate_grant_binding(grant, args)
    }
    pub(super) fn validate_grant_binding(
        &self,
        grant: &ToolGrant,
        args: &Value,
    ) -> Result<(), HostError> {
        let projection = match &grant.readonly_worker_id {
            None => &self.projection,
            Some(id) => {
                &self
                    .worker
                    .as_ref()
                    .filter(|worker| worker.lease.id() == id)
                    .ok_or(HostError("permission_policy_changed"))?
                    .projection
            }
        };
        if grant.facts["granted"] != true
            || self.access.snapshot()?.1 != grant.revision
            || peer_protocol::approval_args_digest(args)
                .map_err(|_| HostError("permission_arguments_invalid"))?
                != grant.digest
            || grant.admission.as_ref().is_some_and(|binding| {
                binding.projection_id != projection.id()
                    || binding.host_epoch != self.run.owner().host_id
            })
            || !projection.has_capability(&grant.capability)
            || self
                .credentials
                .normalized_conversation(&self.identity)
                .map_err(HostError)?
                .as_deref()
                != Some(grant.credential_revision.as_str())
        {
            return Err(HostError("permission_policy_changed"));
        }
        if let Some(binding) = &grant.vault_binding {
            self.validate_vault(binding, &grant.capability, args)?;
        }
        self.validate_related_browser_origins(grant)?;
        for scope in grant.scopes.iter().chain(grant.dynamic_root.iter()) {
            scope.validate()?;
        }
        if let Some(reason) = grant.goal_intake.denial(&self.home) {
            return Err(HostError(reason));
        }
        Ok(())
    }
    /// `read_file("spec.md")` is resolved to the Matter file before authorization.
    /// If a caller still hands the relative alias to the read-scope observer,
    /// recover that Matter file instead of failing because the worktree copy
    /// does not exist.
    async fn matter_alias_scope(
        &mut self,
        capability: &str,
        args: &Value,
        workspace: &Path,
    ) -> Result<Option<ResolvedReadScope>, HostError> {
        let Some(root) = self.bound_matter_root() else {
            return Ok(None);
        };
        let Some(alias) = args.get("path").and_then(Value::as_str) else {
            return Ok(None);
        };
        let relative = alias.trim().trim_start_matches("./");
        if !crate::providers::matter_read_alias(relative) {
            return Ok(None);
        }
        let raw = Path::new(relative);
        if raw.is_absolute()
            || raw.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Ok(None);
        }
        match self
            .wait_owned(ResolvedReadScope::observe_request(
                root.join(relative),
                capability.to_owned(),
                workspace.to_owned(),
                "file_unavailable",
            ))
            .await??
        {
            ReadScopeObservation::Resolved { scope, .. }
                if Path::new(&scope.facts.path).starts_with(&root) =>
            {
                Ok(Some(scope))
            }
            ReadScopeObservation::InvalidTarget(_) => Ok(None),
            ReadScopeObservation::Resolved { .. } => Ok(None),
        }
    }

    fn bound_matter_root(&self) -> Option<std::path::PathBuf> {
        let id = self
            .delegated_contract
            .as_ref()
            .and_then(|contract| contract.matter_id.as_deref())?;
        crate::providers::canonical_matter_root(&self.home, id)
    }

    fn bound_attachment_root(&self) -> Option<std::path::PathBuf> {
        let ws = self.access.bot_workspace_id()?;
        crate::providers::canonical_attachment_files_root(&self.home, &ws)
    }

    fn is_verified_read_root_path(&self, path: &Path) -> bool {
        self.providers
            .write_scope()
            .is_some_and(|scope| scope.contains_verified_read_root(path))
    }

    pub(super) async fn authorize(
        &mut self,
        operation: PermissionCall<'_>,
        permission: ProviderPermission,
        (risk, diagnostic): (Option<ShellRisk>, Option<&Value>),
        read_path: Option<(PathBuf, &'static str)>,
        hook: (HookDecision, Option<HostError>),
        goal_intake: GoalIntake,
    ) -> Result<ToolGrant, HostError> {
        let PermissionCall {
            call,
            capability,
            args,
            ..
        } = operation;
        if peer_protocol::browser::BrowserCapability::from_id(capability).is_some() {
            crate::providers::browser::control::check_turn(
                &self.home,
                &self.identity.conversation_id,
                &self.identity.stream_id,
                capability,
                args,
            )?;
        }
        let selection = if capability == "local.browser.session"
            && args["action"] == "open"
            && (args.get("selectionId").is_some() || args["targetKind"] == "explicit_attach")
        {
            let kind = serde_json::from_value(args["targetKind"].clone())
                .map_err(|_| HostError("browser_selection_unavailable"))?;
            let owner = peer_browser::managed::Owner {
                bot: self.browser_owner_id()?,
                conversation: self.identity.conversation_id.clone(),
                target_key: args["targetKey"].as_str().unwrap_or("page").into(),
            };
            let run = self
                .store
                .read_conversation_execution(&owner.conversation)?
                .ok_or(HostError("browser_selection_unavailable"))?;
            if run.identity.stream_id != self.identity.stream_id
                || run.attribution["workspaceId"] != owner.bot
                || !eligible_for_browser_selection(
                    run.attribution["role"].as_str(),
                    self.worker.is_some(),
                    self.direct_remote,
                )
            {
                return Err(HostError("browser_selection_unavailable"));
            }
            Some(
                crate::providers::browser::control::SelectionReview::reserve(
                    &self.home,
                    &owner,
                    args["selectionId"]
                        .as_str()
                        .ok_or(HostError("browser_selection_unavailable"))?,
                    kind,
                    call,
                    &self.identity.stream_id,
                )?,
            )
        } else {
            None
        };
        let (hook, hook_interrupted) = hook;
        if hook_interrupted.is_none() {
            self.source_current()?;
        }
        let digest = peer_protocol::approval_args_digest(args)
            .map_err(|_| HostError("permission_arguments_invalid"))?;
        let (level, revision) = self.access.snapshot()?;
        let admission = self.tool_admission()?;
        let (scope, mut inside, read_path_error) = if let Some((path, path_unavailable)) = read_path
        {
            let workspace = self.workspace.clone();
            match self
                .wait_owned(ResolvedReadScope::observe_request(
                    path,
                    capability.to_owned(),
                    workspace.clone(),
                    path_unavailable,
                ))
                .await??
            {
                ReadScopeObservation::Resolved { scope, inside } => {
                    (Some(scope), Some(inside), None)
                }
                ReadScopeObservation::InvalidTarget(error) => {
                    if let Some(scope) = self
                        .matter_alias_scope(capability, args, &workspace)
                        .await?
                    {
                        (Some(scope), Some(true), None)
                    } else {
                        self.source_current()?;
                        self.check_delegated_action_gate()?;
                        if self.access.snapshot()?.1 != revision {
                            return Err(HostError("permission_policy_changed"));
                        }
                        (None, None, Some(error))
                    }
                }
            }
        } else {
            (None, None, None)
        };
        let in_attachment_root = permission == ProviderPermission::Read
            && self.bound_attachment_root().is_some_and(|root| {
                scope
                    .as_ref()
                    .is_some_and(|s| Path::new(&s.facts.path).starts_with(&root))
            });
        if inside == Some(false)
            && permission == ProviderPermission::Read
            && (in_attachment_root
                || self.bound_matter_root().is_some_and(|root| {
                    scope
                        .as_ref()
                        .is_some_and(|s| Path::new(&s.facts.path).starts_with(&root))
                })
                || scope
                    .as_ref()
                    .is_some_and(|s| self.is_verified_read_root_path(Path::new(&s.facts.path))))
        {
            inside = Some(true);
        }
        let external_write = operation
            .write_scope
            .is_some_and(|s| s["kind"] == "external_write")
            && peer_store::vault_rules::ordinary_write(capability);
        let mut vault_binding =
            if !external_write && peer_store::vault_rules::ordinary_write(capability) {
                None
            } else {
                self.bind_vault(capability, args)?
            };
        let scope_value = scope
            .as_ref()
            .map(|s| s.value())
            .or_else(|| operation.write_scope.cloned())
            .or_else(|| {
                crate::providers::browser::argument_record(capability, args).map(|mut review| {
                    if capability == "local.browser.transfer"
                        && args["action"] == "upload"
                        && let [peer_protocol::ExecutionResourceScope::RemoteObject { r#ref }] =
                            operation.resource_scopes
                    {
                        review["uploadRef"] = json!(r#ref);
                    }
                    if let Some(selected) = &selection {
                        review["userSelection"] = selected.details.clone();
                    }
                    let origin = vault_binding.as_ref().map(|binding| &binding.target);
                    json!({"arguments":review,"originScope":origin})
                })
            })
            .unwrap_or_else(|| json!(capability));
        let vault_decision = vault_binding.as_ref().and_then(VaultBinding::decision);
        let project_control = permission == ProviderPermission::ProjectControl;
        let workspace_revision = workspace_revision_preauthorized(
            level,
            permission,
            &operation,
            self.direct_remote,
            self.worker.is_some(),
            self.direct_reissue.is_some(),
        );
        let destructive = operation.destructive_review.is_some();
        let task_commit = task_commit_preauthorized(
            level,
            permission,
            &operation,
            CommitContext {
                managed_write: self.managed_worker()
                    && self
                        .delegated_contract
                        .as_ref()
                        .is_some_and(|contract| !contract.read_only)
                    && self
                        .providers
                        .write_scope()
                        .is_some_and(|scope| scope.task_repository.is_some())
                    && vault_binding.is_some()
                    && operation.resource_scopes.iter().any(|scope| {
                        matches!(
                            scope,
                            peer_protocol::ExecutionResourceScope::GitCommonDir { .. }
                        )
                    }),
                remote: self.direct_remote,
                reissue: self.direct_reissue.is_some(),
                background: self.direct_background,
                explorer: self.worker.is_some(),
            },
            hook,
            vault_decision,
        );
        let owner_file = level == LocalAccessLevel::FullLocal
            && self.surface == ExecutionSurface::DirectTurn
            && self.direct_reissue.is_none()
            && !self.direct_remote
            && !self.direct_background
            && self.automation_policy.is_none()
            && self
                .file_instruction
                .as_ref()
                .is_some_and(|(_, text)| matches_file_instruction(text, &operation));
        let force_approval = !owner_file
            && explicit_review_required(&operation, workspace_revision, task_commit)
            || destructive
                && (level != LocalAccessLevel::FullLocal
                    || self.direct_remote
                    || self.direct_background);
        let local_bot = (self.access.follows_bot() || self.surface == ExecutionSurface::DirectTurn)
            && !self.direct_remote
            && !self.direct_background
            && self.automation_policy.is_none()
            && self.worker.is_none();
        let builtin = diagnostic.is_some_and(is_readonly_diagnostic_kind);
        let host_read = local_bot
            && (builtin
                || (permission == ProviderPermission::Read
                    && crate::providers::local_access::ordinary_read(capability)));
        // The group provider classifies create/send as Read only for a
        // principal-bound receipt replay. A cache miss cannot dispatch from
        // that prepared effect. Never prompt Global again for this lookup.
        let group_observation = local_bot
            && self.surface == ExecutionSurface::DirectTurn
            && permission == ProviderPermission::Read
            && matches!(
                capability,
                "local.group.read" | "local.group.list" | "local.group.create" | "local.group.send"
            );
        let global_local_read = !host_read
            && !group_observation
            && self.direct_global
            && level == LocalAccessLevel::AskBeforeLocal
            && permission == ProviderPermission::Read
            && !in_attachment_root
            && !matches!(capability, "local.web.search" | "local.web.fetch");
        let permitted = self.direct_reissue.is_none()
            && !force_approval
            && !global_local_read
            && !(self.direct_background
                && matches!(
                    permission,
                    ProviderPermission::FileWrite
                        | ProviderPermission::Shell
                        | ProviderPermission::Mcp
                        | ProviderPermission::External
                ))
            && (host_read || project_control || automatic(level, permission, risk, inside));
        let automation = self
            .automation_policy
            .as_ref()
            .and_then(|policy| evaluate_automation_policy(policy, capability, permission, risk));
        let mut goal_denial = goal_intake.denial(&self.home);
        let deny_shell = permission == ProviderPermission::Shell
            && self
                .delegated_contract
                .as_ref()
                .is_some_and(|contract| contract.read_only)
            && (!matches!(risk, Some(ShellRisk::Inert | ShellRisk::LocalRead))
                || diagnostic
                    .is_none_or(|facts| !is_readonly_diagnostic_kind(facts) || !host_read));
        let (mut granted, mut reason, terminal, prompted) = if deny_shell
            || diagnostic.is_some_and(|f| f["kind"] == "denied")
        {
            (false, "read_only_shell_denied", None, false)
        } else if self.worker.is_some()
            && (permission != ProviderPermission::Read || inside == Some(false))
        {
            (false, "explorer_scope_denied", None, false)
        } else if (permission == ProviderPermission::ProjectWrite
            && (!self.direct_global || self.direct_remote || !operation.requires_once_approval))
            || ((project_control || permission == ProviderPermission::ProjectWrite)
                && self.surface != ExecutionSurface::DirectTurn)
        {
            (false, "out_of_scope", None, false)
        } else if self.direct_remote
            && (!matches!(
                permission,
                ProviderPermission::Read | ProviderPermission::ProjectControl
            ) || inside == Some(false))
        {
            (false, "desktop_approval_required", None, false)
        } else if destructive && level == LocalAccessLevel::RestrictedLocal {
            (false, "destructive_operation_read_only", None, false)
        } else if local_bot
            && level == LocalAccessLevel::RestrictedLocal
            && (permission == ProviderPermission::FileWrite
                || permission == ProviderPermission::Shell && !builtin)
        {
            (false, "read_only_scope_denied", None, false)
        } else if permission == ProviderPermission::UserInput {
            if self.interactive_user_input {
                (
                    true,
                    crate::providers::interaction::SELF_GRANT_REASON,
                    None,
                    false,
                )
            } else {
                (
                    false,
                    crate::providers::interaction::UNAVAILABLE,
                    None,
                    false,
                )
            }
        } else if let Some(interruption) = hook_interrupted {
            (false, "hook_interrupted", Some(interruption), false)
        } else if let Some(reason) = goal_denial {
            (false, reason, None, false)
        } else if hook == HookDecision::Deny {
            (false, "hook_denied", None, false)
        } else if let Some((false, auto_reason)) = automation {
            (false, auto_reason, None, false)
        } else if let Some(error) = read_path_error {
            (false, error.0, None, false)
        } else if vault_decision == Some(VaultRuleDecision::Deny) {
            self.record_vault_binding(
                vault_binding.as_ref().expect("matched binding"),
                capability,
                call,
            )?;
            (false, "vault_rule_denied", None, false)
        } else if vault_decision == Some(VaultRuleDecision::AllowAlways)
            && !destructive
            && (hook == HookDecision::Allow || permission != ProviderPermission::Shell)
            && !self.direct_remote
            && self.direct_reissue.is_none()
            && !operation.requires_process_approval
            && (!operation.requires_once_approval
                || external_write && local_bot && hook == HookDecision::Allow)
        {
            self.record_vault_binding(
                vault_binding.as_ref().expect("matched binding"),
                capability,
                call,
            )?;
            (true, "vault_rule_allowed", None, false)
        } else if task_commit && permitted {
            (true, TASK_COMMIT_REASON, None, false)
        } else if let Some((true, auto_reason)) = automation
            && !force_approval
            && (hook == HookDecision::Allow || permission != ProviderPermission::Shell)
            && vault_decision != Some(VaultRuleDecision::AskFirst)
        {
            if hook == HookDecision::Allow {
                (true, auto_reason, None, false)
            } else {
                (false, "hook_denied", None, false)
            }
        } else if permitted
            && hook == HookDecision::Allow
            && vault_decision != Some(VaultRuleDecision::AskFirst)
        {
            (
                true,
                admission_reason(permission, level, workspace_revision),
                None,
                false,
            )
        } else {
            let session_key = (self.surface != ExecutionSurface::DirectTurn
                && self.worker.is_none()
                && session_eligible(&operation, force_approval, hook, vault_decision))
            .then(|| self.session_op_key(revision, capability, args))
            .transpose()?;
            if let Some(key) = session_key.as_deref()
                && self.access.has_session_approval(revision, key)?
            {
                (true, "approved_for_tui_session", None, false)
            } else {
                if vault_decision == Some(VaultRuleDecision::AskFirst) {
                    self.record_vault_binding(
                        vault_binding.as_ref().expect("matched binding"),
                        capability,
                        call,
                    )?;
                }
                let (reason_code, reason_hint) = if let Some(reason) = operation.destructive_review
                {
                    ("destructive_operation_review", reason)
                } else if hook == HookDecision::Ask {
                    (
                        "hook_ask",
                        "The pre-execution hook requires approval before this call.",
                    )
                } else if selection.is_some() {
                    (
                        "browser_target_review",
                        "Review the browser target, owner and scope before approving this call once.",
                    )
                } else if operation.requires_scoped_approval {
                    (
                        "scoped_revision_review",
                        "Review the target and its expected revision before applying this update.",
                    )
                } else if operation.requires_once_approval {
                    if permission == ProviderPermission::ProjectWrite {
                        (
                            "project_creation_review",
                            "Review the canonical folder and initial Bot settings. This request requires approval for this call only.",
                        )
                    } else if level == LocalAccessLevel::AskBeforeLocal {
                        (
                            "ask_before_local",
                            "The current access level requires approval before this local call.",
                        )
                    } else {
                        (
                            "local_approval_required",
                            "This action needs your approval before local execution.",
                        )
                    }
                } else if operation.requires_process_approval {
                    (
                        "approval_required_no_os_sandbox",
                        "This child process has no OS filesystem sandbox. Only one-time approval is available.",
                    )
                } else if self.direct_reissue.is_some() {
                    (
                        "reissue_review",
                        "Review the scope again before approving the reissued call.",
                    )
                } else if self.direct_background {
                    (
                        "background_review",
                        "This background call requires explicit approval.",
                    )
                } else if vault_decision == Some(VaultRuleDecision::AskFirst) {
                    (
                        "vault_ask_first",
                        "A Vault rule requires approval before this call.",
                    )
                } else if permission == ProviderPermission::Read && inside == Some(false) {
                    (
                        "outside_workspace_read",
                        "Outside workspace file read requires approval.",
                    )
                } else if level == LocalAccessLevel::AskBeforeLocal {
                    (
                        "ask_before_local",
                        "The current access level requires approval before this local call.",
                    )
                } else {
                    (
                        "local_approval_required",
                        "This action needs your approval before local execution.",
                    )
                };
                let decided = self
                    .decide(
                        operation,
                        &digest,
                        &scope_value,
                        revision,
                        DecisionContext {
                            risk_level: if destructive {
                                ShellRisk::Destructive.as_str()
                            } else {
                                risk_label(permission, risk)
                            },
                            reason: reason_hint,
                            reason_code,
                            session_key,
                            suggested_rule_scope: if destructive {
                                None
                            } else {
                                self.suggested_vault_scope(vault_binding.as_ref())
                            },
                        },
                    )
                    .await?;
                (decided.0, decided.1, decided.2, true)
            }
        };
        if granted && reason == "approved_vault_rule" {
            vault_binding = self.bind_vault(capability, args)?;
            if vault_binding.as_ref().and_then(VaultBinding::decision)
                != Some(VaultRuleDecision::AllowAlways)
            {
                granted = false;
                reason = "permission_policy_changed";
            }
        }
        if granted && let Some(changed) = goal_intake.denial(&self.home) {
            goal_denial = Some(changed);
            reason = changed;
            granted = false;
        }
        let credential_revision = if granted {
            self.credentials
                .normalized_conversation(&self.identity)
                .map_err(HostError)?
                .ok_or(HostError("execution_identity_invalid"))?
        } else {
            String::new()
        };
        let duration = approval_duration(granted, reason);
        let mut grant = ToolGrant {
            facts: json!({"grantId":format!("grant-{}",uuid::Uuid::new_v4()),"toolCallId":call,"granted":granted,"scope":scope_value,"duration":duration,"decidedAt":now(),"reason":reason,"metadata":{"policyRevision":self.access.policy_revision(&self.identity.stream_id, revision)?}}),
            additional: vec![],
            terminal,
            capability: capability.into(),
            call: call.into(),
            digest,
            revision,
            scopes: scope.into_iter().collect(),
            read_tool: if builtin {
                "read_only_shell"
            } else {
                operation.tool
            }
            .to_owned(),
            dynamic_root: if granted && (builtin || capability == "local.search.aggregate") {
                Some(
                    ResolvedReadScope::observe(
                        self.workspace.clone(),
                        capability.into(),
                        self.workspace.clone(),
                    )
                    .await?,
                )
            } else {
                None
            },
            credential_revision,
            admission,
            // A user-approved read outside the workspace covers the Git
            // configuration sources that the same call discovers.
            outside_read_decision: (granted
                && inside == Some(false)
                && matches!(reason, "approved_once_in_tui" | "approved_for_tui_session"))
            .then_some(reason),
            readonly_worker_id: self
                .worker
                .as_ref()
                .map(|worker| worker.lease.id().to_owned()),
            goal_intake,
            goal_denial,
            prompted,
            browser_selection: None,
            vault_binding,
            related_browser_origins: Vec::new(),
            read_path_error: read_path_error.filter(|error| error.0 == reason),
        };
        if let Some(plan) = scope_value.get("groupReview") {
            grant.facts["metadata"]["reviewDigest"] = plan["digest"].clone();
        }
        if owner_file && let Some((input, _)) = &self.file_instruction {
            grant.facts["metadata"]["ownerInputId"] = json!(input);
            grant.facts["metadata"]["reviewDigest"] = scope_value["fileReview"]["digest"].clone();
            if granted {
                self.file_instruction = None;
            }
        }
        if let Some(admission) = &grant.admission {
            grant.facts["capabilityId"] = json!(capability);
            grant.facts["metadata"]["admission"] = json!(admission);
            grant.facts["metadata"]["argsDigest"] = json!(grant.digest);
            grant.facts["metadata"]["declaredScopes"] = json!(operation.resource_scopes);
        }
        if let Some(rule) = grant
            .vault_binding
            .as_ref()
            .and_then(|binding| binding.rule.as_ref())
        {
            grant.facts["metadata"]["vaultRuleId"] = json!(rule.id);
            grant.facts["metadata"]["vaultRuleRevision"] = json!(rule.revision);
        }
        if let Some(worker) = &self.worker {
            grant.facts["metadata"]["readonlyWorkerId"] = json!(worker.lease.id());
        }
        if granted {
            self.validate_grant(&grant, args)?;
            if capability == "local.browser.transfer" && args["action"] == "upload" {
                crate::providers::browser::upload::bind_grant(
                    &self.home,
                    &grant.facts,
                    &grant.digest,
                )?;
            }
            if peer_protocol::browser::BrowserCapability::from_id(capability).is_some() {
                self.authorize_related_browser_origins(&mut grant, operation, risk)
                    .await?;
            }
        }
        if granted && let Some(selected) = selection {
            if !grant.prompted || grant.facts["duration"] != "once" {
                return Err(HostError("permission_grant_invalid"));
            }
            selected.approve(
                grant.facts["grantId"]
                    .as_str()
                    .ok_or(HostError("permission_grant_invalid"))?,
            )?;
            grant.browser_selection = Some(std::sync::Arc::new(selected));
        }
        Ok(grant)
    }
    async fn decide(
        &mut self,
        operation: PermissionCall<'_>,
        digest: &str,
        scope: &Value,
        revision: u64,
        ctx: DecisionContext<'_>,
    ) -> Result<(bool, &'static str, Option<HostError>), HostError> {
        let PermissionCall {
            call,
            capability,
            args,
            tool,
            resource_scopes,
            ..
        } = operation;
        self.source_current()?;
        if self
            .direct_reissue
            .as_ref()
            .is_some_and(|reissue| &reissue.scope != scope)
        {
            return Err(HostError("project_reissue_scope_changed"));
        }
        let store = ApprovalStore::new(&self.home);
        let nonce = uuid::Uuid::new_v4();
        let id = if peer_protocol::browser::BrowserCapability::from_id(capability).is_some() {
            let op = peer_protocol::approval_args_digest(args)
                .map_err(|_| HostError("permission_arguments_invalid"))?;
            let stamp = peer_protocol::browser::approval_scope_digest(
                capability,
                call,
                &op,
                scope,
                ctx.suggested_rule_scope.as_ref(),
            )
            .map_err(|_| HostError("permission_arguments_invalid"))?;
            format!("approval-browser-v1-{nonce}-{stamp}")
        } else {
            format!("approval-{call}-{nonce}")
        };
        let at = now();
        let now_utc = time::OffsetDateTime::now_utc();
        let expiry = now_utc + time::Duration::minutes(5);
        let expiry = self
            .direct_reissue
            .as_ref()
            .map_or(expiry, |reissue| expiry.min(reissue.expires_at));
        let wait = Duration::try_from(expiry - now_utc)
            .map_err(|_| HostError("permission_wait_expired"))?;
        let deadline = expiry
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| HostError("invalid_host_time"))?;
        let policy = self
            .access
            .policy_revision(&self.identity.stream_id, revision)?;
        let direct = self.surface == ExecutionSurface::DirectTurn;
        if self.direct_remote {
            return Ok((false, "desktop_approval_required", None));
        }
        let bot = if direct {
            self.access.bot_principal()?
        } else {
            None
        };
        let request = HostApproval {
            approval_id: &id,
            workspace_id: bot.as_ref().map(|bot| bot.workspace_id.as_str()),
            conversation_id: &self.identity.conversation_id,
            stream_id: &self.identity.stream_id,
            plan_id: None,
            session_id: None,
            capability_id: capability,
            args_digest: digest,
            policy_revision: &policy,
            created_at: &at,
            deadline_at: Some(&deadline),
        };
        let mut browser_prefix = if self.browser_dispatch {
            let (observed, prefix) = self
                .store
                .browser_dispatch_history(&self.identity.conversation_id, None)?;
            if !observed.same_execution_source(&self.expected) {
                return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
            }
            Some(prefix)
        } else {
            None
        };
        let review = review::build(operation, scope, &ctx);
        let row = if direct {
            let runtime_worker = self.delegated_contract.as_ref().and_then(|contract| {
                let run_id = contract
                    .plan_id
                    .as_deref()
                    .filter(|_| self.managed_worker())?;
                Some(
                    peer_protocol::runtime_harness::RuntimeWorkerApprovalBinding {
                        run_id,
                        session_id: &contract.session_id,
                        attempt_id: &self.identity.stream_id,
                        lease_id: &self.run.owner().host_id,
                        param_hash: digest,
                    },
                )
            });
            let operation_digest = peer_protocol::approval_args_digest(args)
                .map_err(|_| HostError("permission_arguments_invalid"))?;
            store.open_project_turn(
                &request,
                ProjectTurnApproval {
                    tool_call_id: call,
                    operation_digest: &operation_digest,
                    scope,
                    suggested_rule_scope: ctx.suggested_rule_scope.as_ref(),
                    review: review.as_deref(),
                    runtime_worker,
                },
            )?
        } else {
            store.open(&request, None)?
        };
        let upload = capability == "local.browser.transfer"
            && args["action"] == "upload"
            && scope.get("browserOrigin").is_none();
        if upload {
            crate::providers::browser::upload::bind(&self.home, &row)?;
        }
        let input = self
            .permission
            .take()
            .ok_or(HostError("permission_unavailable"))?;
        let access = self.access.clone();
        let owned = self.owned.clone();
        let allowed_decisions = if scope.get("groupReview").is_some() {
            json!(["allow_once", "deny"])
        } else if ctx.suggested_rule_scope.is_some() && direct {
            json!(["allow_once", "allow_always", "deny"])
        } else if ctx.session_key.is_some() {
            json!(["allow_once", "allow_task", "deny"])
        } else {
            json!(["allow_once", "deny"])
        };
        let mut prompt = json!({
            "approval": row,
            "toolCallId": call,
            "tool": tool,
            "capabilityId": capability,
            "workspacePath": self.workspace.to_string_lossy(),
            "reason": ctx.reason,
            "riskLevel": ctx.risk_level,
            "reasonCode": ctx.reason_code,
            "approvalReview": review,
            "allowedDecisions": allowed_decisions,
            "arguments": crate::providers::browser::argument_record(capability,args).as_ref().unwrap_or(args),
            "scopes": [scope],
            "executionResourceScopes": resource_scopes,
        });
        if direct {
            let run = self
                .store
                .read_conversation_execution(&self.identity.conversation_id)?
                .ok_or(HostError("conversation_execution_changed"))?;
            let pending = run
                .pending_tools
                .iter()
                .find(|pending| pending.tool_call_id == call)
                .ok_or(HostError("conversation_execution_changed"))?;
            if pending.phase == peer_protocol::ConversationDispatchPhase::Dispatching
                && ctx.reason_code == "outside_workspace_read"
            {
                prompt["secondaryRead"] = json!(true);
            }
            prompt["preparedMessageId"] = json!(pending.message_id);
        }
        let result=self.wait_owned(async {
            let decision=input.decide(prompt,&owned);tokio::pin!(decision);
            let expiry=tokio::time::sleep(wait);tokio::pin!(expiry);
            let mut tick=tokio::time::interval(Duration::from_millis(100));
            loop {tokio::select!{biased;
                _=owned.cancelled()=>return (LocalPermissionDecision::Cancel,false),
                _=&mut expiry=>return (LocalPermissionDecision::Timeout,false),
                _=tick.tick()=>{let current=access.snapshot();if current.is_err()||current.is_ok_and(|s|s.1!=revision){return (LocalPermissionDecision::Cancel,true);}},
                result=&mut decision=>return (result,false),
            }}
        }).await;
        input.resume_after_decision().await;
        self.permission = Some(input);
        if direct && self.project_lease.is_some_and(|lease| !lease()) {
            return Err(HostError("project_host_lease_changed"));
        }
        let (mut decision, changed) = match result {
            Ok(decision) => decision,
            Err(error) => (LocalPermissionDecision::Cancel, error.0 != "CANCELLED"),
        };
        let current = if direct {
            self.direct_approval_source_current(browser_prefix.as_mut())
        } else {
            self.source_current()
        };
        let cancelled = current == Err(HostError("CANCELLED"));
        if cancelled {
            decision = LocalPermissionDecision::Cancel;
        } else if direct && time::OffsetDateTime::now_utc() >= expiry {
            decision = LocalPermissionDecision::Timeout;
        }
        if ctx.session_key.is_none() && decision == LocalPermissionDecision::ApproveSession {
            decision = LocalPermissionDecision::Deny;
        }
        if upload
            && matches!(
                decision,
                LocalPermissionDecision::Approve | LocalPermissionDecision::ApprovePersistent
            )
            && (decision != LocalPermissionDecision::Approve
                || !crate::providers::browser::upload::chosen(&self.home, &row))
        {
            decision = LocalPermissionDecision::Deny;
        }
        let persistent_scope = if decision == LocalPermissionDecision::ApprovePersistent {
            bot.as_ref()
                .zip(ctx.suggested_rule_scope.as_ref())
                .and_then(|(principal, suggested)| {
                    self.bind_vault(capability, args)
                        .ok()
                        .flatten()
                        .and_then(|binding| self.suggested_vault_scope(Some(&binding)))
                        .filter(|observed| {
                            observed == suggested && principal.workspace_id == row["workspaceId"]
                        })
                })
        } else {
            None
        };
        if decision == LocalPermissionDecision::ApprovePersistent && persistent_scope.is_none() {
            decision = LocalPermissionDecision::Deny;
        }
        let policy_changed =
            !cancelled && (changed || self.access.snapshot()?.1 != revision || current.is_err());
        let permitted = matches!(
            decision,
            LocalPermissionDecision::Approve
                | LocalPermissionDecision::ApproveSession
                | LocalPermissionDecision::ApprovePersistent
        ) && !policy_changed;
        let state = if permitted {
            ApprovalState::Approved
        } else if policy_changed {
            ApprovalState::Stale
        } else {
            match decision {
                LocalPermissionDecision::Timeout => ApprovalState::Expired,
                LocalPermissionDecision::Cancel => ApprovalState::Cancelled,
                _ => ApprovalState::Denied,
            }
        };
        let decision_reason = if policy_changed {
            Some("permission_policy_changed")
        } else {
            match decision {
                LocalPermissionDecision::Approve | LocalPermissionDecision::ApproveSession => None,
                LocalPermissionDecision::ApprovePersistent => Some("local_user_allowed_always"),
                LocalPermissionDecision::Deny => Some("local_user_denied"),
                LocalPermissionDecision::Unavailable => Some("permission_unavailable"),
                LocalPermissionDecision::Cancel => Some("permission_cancelled"),
                LocalPermissionDecision::Timeout => Some("permission_timeout"),
            }
        };
        let decided = store.decide(
            &row,
            state,
            if policy_changed
                || decision == LocalPermissionDecision::Timeout
                || decision == LocalPermissionDecision::Unavailable
                || decision == LocalPermissionDecision::Cancel
            {
                ApprovalDecision::Policy
            } else {
                ApprovalDecision::LocalUser
            },
            &now(),
            decision_reason,
            None,
        )?;
        if policy_changed {
            return Ok((
                false,
                "permission_policy_changed",
                Some(
                    current
                        .err()
                        .unwrap_or(HostError("permission_policy_changed")),
                ),
            ));
        }
        Ok(match decision {
            LocalPermissionDecision::ApprovePersistent => {
                let observed = persistent_scope
                    .as_ref()
                    .expect("validated persistent approval");
                if self
                    .direct_approval_source_current(browser_prefix.as_mut())
                    .is_err()
                    || self.access.snapshot()?.1 != revision
                {
                    return Ok((false, "permission_policy_changed", None));
                }
                let active = PolicyStore::new(&self.home).activate_vault_approval(
                    &row,
                    &decided,
                    observed,
                    &now(),
                );
                if active.is_err() {
                    return Ok((false, "vault_approval_not_committed", None));
                }
                (true, "approved_vault_rule", None)
            }
            LocalPermissionDecision::Approve => (true, "approved_once_in_tui", None),
            LocalPermissionDecision::ApproveSession => {
                if let Some(key) = ctx.session_key
                    && self.access.remember_session_approval(revision, key)?
                {
                    (true, "approved_for_tui_session", None)
                } else {
                    (true, "approved_once_in_tui", None)
                }
            }
            LocalPermissionDecision::Deny => (false, "denied_in_tui", None),
            LocalPermissionDecision::Unavailable => (false, "tui_approval_unavailable", None),
            LocalPermissionDecision::Cancel if direct && !cancelled => {
                (false, "permission_cancelled", None)
            }
            LocalPermissionDecision::Cancel => {
                (false, "permission_cancelled", Some(HostError("CANCELLED")))
            }
            LocalPermissionDecision::Timeout if direct => (false, "permission_wait_expired", None),
            LocalPermissionDecision::Timeout => (
                false,
                "permission_wait_expired",
                Some(HostError("waiting_user")),
            ),
        })
    }

    /// The workspace pump can durably enqueue a followup while this turn has
    /// lent its foreground slice. Only append-only user input may join the
    /// snapshot; any rewrite of the prepared call, scope, or history closes it.
    fn direct_approval_source_current(
        &mut self,
        prefix: Option<&mut peer_store::BrowserHistoryPrefix>,
    ) -> Result<(), HostError> {
        self.authority()?;
        if let Some(prefix) = prefix {
            if !self.store.browser_source_matches(&self.expected)? {
                let (current, advanced) = self
                    .store
                    .browser_dispatch_history(&self.identity.conversation_id, Some(prefix))
                    .map_err(|_| HostError("CONTEXT_SNAPSHOT_CHANGED"))?;
                if !current.same_authority_after_content_commit(&self.expected) {
                    return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
                }
                self.expected = current;
                *prefix = advanced;
            }
            return Ok(());
        }
        let fresh = self
            .store
            .read_execution_history(&self.identity.conversation_id)?;
        if fresh.same_execution_source(&self.expected)
            && fresh.history.content_revision == self.expected.history.content_revision
        {
            return Ok(());
        }
        let additional = fresh
            .history
            .messages
            .strip_prefix(self.expected.history.messages.as_slice())
            .filter(|rows| {
                !rows.is_empty()
                    && rows
                        .iter()
                        .all(|row| row["role"] == "user" && row["kind"] == "user_input")
            })
            .ok_or(HostError("CONTEXT_SNAPSHOT_CHANGED"))?;
        if !fresh.same_authority_after_content_commit(&self.expected)
            || self
                .expected
                .history
                .content_revision
                .checked_add(additional.len() as u64)
                != Some(fresh.history.content_revision)
        {
            return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
        }
        self.expected = fresh;
        Ok(())
    }
    /// A read scope that the running Provider discovers. `repository` names
    /// the observed repository when `path` is one of its Git configuration
    /// sources. In a session delegated by a Bot, one outside read decision of
    /// a `git_query` covers the other configuration sources of that call, and
    /// "repeat" is remembered for that repository. Every other read scope keeps
    /// its own decision.
    pub(super) async fn authorize_read(
        &mut self,
        grant: &mut ToolGrant,
        args: &Value,
        path: PathBuf,
        config_repository: Option<&Path>,
    ) -> Result<(), HostError> {
        self.validate_grant(grant, args)?;
        let capability = grant.capability.clone();
        let workspace = self.workspace.clone();
        let target = self
            .wait_owned(ResolvedReadScope::observe(path, capability, workspace))
            .await?;
        self.validate_grant(grant, args)?;
        let target = target?;
        if grant
            .scopes
            .iter()
            .any(|s| s.covers(Path::new(&target.facts.path)))
        {
            return Ok(());
        }
        if grant.scopes.len() + grant.additional.len() >= 128 {
            return Err(HostError("permission_resource_limit"));
        }
        let root = ResolvedReadScope::observe(
            self.workspace.clone(),
            grant.capability.clone(),
            self.workspace.clone(),
        )
        .await?;
        let inside = root.covers(Path::new(&target.facts.path))
            || self
                .bound_attachment_root()
                .is_some_and(|att_root| Path::new(&target.facts.path).starts_with(&att_root))
            || self.is_verified_read_root_path(Path::new(&target.facts.path));
        let scope = if inside { root } else { target };
        let level = self.access.snapshot()?.0;
        // A session delegated by a Bot decides the Git configuration sources of
        // one query together. Other sessions keep one decision per path.
        let grouped = self.access.follows_bot();
        let (granted, reason, terminal) = if self.worker.is_some() && !inside {
            (false, "explorer_scope_denied", None)
        } else if !inside && self.direct_remote {
            (false, "desktop_approval_required", None)
        } else if !inside
            && let Some((allowed, auto_reason)) = self.automation_policy.as_ref().and_then(|p| {
                evaluate_automation_policy(p, &grant.capability, ProviderPermission::Read, None)
            })
        {
            (allowed, auto_reason, None)
        } else if level == LocalAccessLevel::FullLocal
            || inside
            || ((grouped || self.surface == ExecutionSurface::DirectTurn)
                && !self.direct_background
                && !self.direct_remote
                && self.automation_policy.is_none()
                && config_repository.is_none()
                && (crate::providers::local_access::ordinary_read(&grant.capability)
                    || is_readonly_diagnostic_kind(&grant.facts["diagnostic"])))
        {
            (true, "host_policy_read", None)
        } else {
            let config = config_repository.filter(|_| grouped);
            let read_key = (self.surface != ExecutionSurface::DirectTurn && self.worker.is_none())
                .then(|| match config {
                    Some(repository) => self.git_config_key(
                        grant.revision,
                        &grant.capability,
                        &repository.to_string_lossy(),
                    ),
                    None => {
                        self.session_read_key(grant.revision, &grant.capability, &scope.facts.path)
                    }
                });
            if let Some(key) = read_key.as_deref()
                && self.access.has_session_approval(grant.revision, key)?
            {
                (true, "approved_for_tui_session", None)
            } else if config.is_some()
                && let Some(reason) = grant.outside_read_decision
            {
                // The user already approved an outside read of this query; its
                // other configuration sources join that decision.
                (true, reason, None)
            } else {
                self.decide(
                    PermissionCall {
                        cwd: None,
                        write_scope: None,
                        requires_process_approval: false,
                        requires_once_approval: false,
                        requires_scoped_approval: false,
                        destructive_review: None,
                        call: &grant.call,
                        capability: &grant.capability,
                        tool: &grant.read_tool,
                        resource_scopes: &[],
                        args,
                    },
                    &scope.approval_digest(&grant.digest)?,
                    &scope.value(),
                    grant.revision,
                    DecisionContext {
                        risk_level: "L1_local_read",
                        reason: if config.is_some() {
                            GIT_CONFIG_REASON
                        } else {
                            "Outside workspace file read requires approval."
                        },
                        reason_code: "outside_workspace_read",
                        session_key: read_key,
                        suggested_rule_scope: None,
                    },
                )
                .await?
            }
        };
        if granted
            && !inside
            && matches!(reason, "approved_once_in_tui" | "approved_for_tui_session")
        {
            grant.outside_read_decision = Some(reason);
        }
        let duration = approval_duration(granted, reason);
        grant.additional.push(json!({"grantId":format!("grant-{}",uuid::Uuid::new_v4()),"toolCallId":grant.call,"granted":granted,"scope":scope.value(),"duration":duration,"decidedAt":now(),"reason":reason}));
        grant.terminal = terminal;
        if !granted {
            return Err(terminal.unwrap_or_else(|| crate::read_scope::denial(&grant.capability)));
        }
        grant.scopes.push(scope);
        self.validate_grant(grant, args)
    }
}
const GIT_CONFIG_REASON: &str = "Git configuration outside the workspace requires approval. One decision covers the other configuration sources of this query.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_group_speaker_and_delegated_workers_cannot_inherit_browser_selections() {
        assert!(eligible_for_browser_selection(
            Some("project_agent"),
            false,
            false
        ));
        for role in [Some("routine_run"), Some("group_speaker"), None] {
            assert!(!eligible_for_browser_selection(role, false, false));
        }
        for role in ["project_agent", "matter_thread"] {
            assert!(!eligible_for_browser_selection(Some(role), true, false));
            assert!(!eligible_for_browser_selection(Some(role), false, true));
        }
    }

    #[test]
    fn evaluate_automation_policy_enforces_grants_and_blocks_high_risk() {
        let observe = AutomationPermissionPolicy {
            preset: "observe".into(),
            allowed_capability_ids: vec!["local.file.read".into()],
            blocked_capability_ids: vec!["local.file.write".into()],
        };
        assert_eq!(
            evaluate_automation_policy(
                &observe,
                "local.shell.exec",
                ProviderPermission::Shell,
                Some(ShellRisk::Privileged),
            ),
            Some((false, "automation_high_risk_blocked"))
        );
        assert_eq!(
            evaluate_automation_policy(
                &observe,
                "local.shell.exec",
                ProviderPermission::Shell,
                Some(ShellRisk::Destructive),
            ),
            Some((false, "automation_high_risk_blocked"))
        );
        assert_eq!(
            evaluate_automation_policy(
                &observe,
                "local.file.write",
                ProviderPermission::FileWrite,
                None,
            ),
            Some((false, "automation_capability_blocked"))
        );
        assert_eq!(
            evaluate_automation_policy(&observe, "local.file.read", ProviderPermission::Read, None),
            Some((true, "automation_grant_allowed"))
        );
        assert_eq!(
            evaluate_automation_policy(&observe, "local.git.query", ProviderPermission::Read, None,),
            Some((false, "automation_observe_read_only"))
        );
        assert_eq!(
            evaluate_automation_policy(
                &observe,
                "local.goal.create_plan",
                ProviderPermission::ConversationGoal,
                None,
            ),
            None
        );

        let workspace_policy = AutomationPermissionPolicy {
            preset: "work_in_workspace".into(),
            allowed_capability_ids: vec!["local.file.write".into()],
            blocked_capability_ids: vec![],
        };
        assert_eq!(
            evaluate_automation_policy(
                &workspace_policy,
                "local.file.write",
                ProviderPermission::FileWrite,
                None,
            ),
            Some((true, "automation_grant_allowed"))
        );
        assert_eq!(
            evaluate_automation_policy(
                &workspace_policy,
                "local.shell.exec",
                ProviderPermission::Shell,
                Some(ShellRisk::LocalRead),
            ),
            Some((false, "automation_capability_not_granted"))
        );
    }

    fn revision<'a>(
        args: &'a Value,
        scoped: bool,
        once: bool,
        process: bool,
    ) -> PermissionCall<'a> {
        PermissionCall {
            call: "call",
            capability: "local.page.update",
            tool: "update_page",
            resource_scopes: &[],
            args,
            write_scope: None,
            cwd: None,
            requires_process_approval: process,
            requires_once_approval: once,
            requires_scoped_approval: scoped,
            destructive_review: None,
        }
    }

    #[test]
    fn session_and_full_local_admit_bot_owned_revisions_only() {
        let args = Value::Null;
        let scoped = revision(&args, true, false, false);
        for level in [LocalAccessLevel::SessionLocal, LocalAccessLevel::FullLocal] {
            assert!(workspace_revision_preauthorized(
                level,
                ProviderPermission::ProjectControl,
                &scoped,
                false,
                false,
                false,
            ));
            assert!(!explicit_review_required(&scoped, true, false));
        }
        assert_eq!(
            admission_reason(
                ProviderPermission::ProjectControl,
                LocalAccessLevel::FullLocal,
                true
            ),
            "local_access_level_full"
        );
        assert_eq!(
            admission_reason(
                ProviderPermission::ProjectControl,
                LocalAccessLevel::SessionLocal,
                true
            ),
            "local_access_level_session"
        );
        for level in [
            LocalAccessLevel::AskBeforeLocal,
            LocalAccessLevel::RestrictedLocal,
        ] {
            assert!(!workspace_revision_preauthorized(
                level,
                ProviderPermission::ProjectControl,
                &scoped,
                false,
                false,
                false,
            ));
            assert!(explicit_review_required(&scoped, false, false));
        }
        assert_eq!(
            admission_reason(
                ProviderPermission::ProjectControl,
                LocalAccessLevel::AskBeforeLocal,
                false
            ),
            "host_policy_project_control"
        );
        for (remote, worker, reissue) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(!workspace_revision_preauthorized(
                LocalAccessLevel::FullLocal,
                ProviderPermission::ProjectControl,
                &scoped,
                remote,
                worker,
                reissue,
            ));
        }
        let once = revision(&args, false, true, false);
        let process = revision(&args, false, false, true);
        let both = revision(&args, true, true, true);
        for operation in [&once, &process, &both] {
            assert!(!workspace_revision_preauthorized(
                LocalAccessLevel::FullLocal,
                ProviderPermission::ProjectControl,
                operation,
                false,
                false,
                false,
            ));
            assert!(explicit_review_required(operation, false, false));
        }
        assert!(!workspace_revision_preauthorized(
            LocalAccessLevel::FullLocal,
            ProviderPermission::FileWrite,
            &scoped,
            false,
            false,
            false,
        ));
        assert!(!workspace_revision_preauthorized(
            LocalAccessLevel::FullLocal,
            ProviderPermission::External,
            &scoped,
            false,
            false,
            false,
        ));
        assert!(explicit_review_required(&scoped, false, false));
    }

    #[test]
    fn only_bound_local_task_commits_may_skip_process_review() {
        use LocalAccessLevel::*;
        let args = Value::Null;
        let commit = PermissionCall {
            capability: "local.git.commit_task",
            ..revision(&args, false, false, true)
        };
        let local = CommitContext {
            managed_write: true,
            remote: false,
            reissue: false,
            background: false,
            explorer: false,
        };
        let check =
            |level, context, operation: &PermissionCall<'_>, hook, vault, expected: bool| {
                let admitted = task_commit_preauthorized(
                    level,
                    ProviderPermission::FileWrite,
                    operation,
                    context,
                    hook,
                    vault,
                );
                assert_eq!(admitted, expected);
                let review = explicit_review_required(operation, false, admitted);
                assert_eq!(review, !expected);
                assert!(!session_eligible(operation, review, hook, vault));
            };
        check(FullLocal, local, &commit, HookDecision::Allow, None, true);
        assert_eq!(approval_duration(true, TASK_COMMIT_REASON), "once");
        for level in [AskBeforeLocal, SessionLocal, RestrictedLocal] {
            check(level, local, &commit, HookDecision::Allow, None, false);
        }
        for context in [
            CommitContext {
                managed_write: false,
                ..local
            },
            CommitContext {
                remote: true,
                ..local
            },
            CommitContext {
                reissue: true,
                ..local
            },
            CommitContext {
                background: true,
                ..local
            },
            CommitContext {
                explorer: true,
                ..local
            },
        ] {
            check(
                FullLocal,
                context,
                &commit,
                HookDecision::Allow,
                None,
                false,
            );
        }
        for operation in [
            PermissionCall {
                capability: "local.other",
                ..commit
            },
            PermissionCall {
                requires_once_approval: true,
                ..commit
            },
            PermissionCall {
                requires_scoped_approval: true,
                ..commit
            },
            PermissionCall {
                destructive_review: Some("review"),
                ..commit
            },
        ] {
            check(
                FullLocal,
                local,
                &operation,
                HookDecision::Allow,
                None,
                false,
            );
        }
        for hook in [HookDecision::Ask, HookDecision::Deny] {
            check(FullLocal, local, &commit, hook, None, false);
        }
        for rule in [VaultRuleDecision::AskFirst, VaultRuleDecision::Deny] {
            check(
                FullLocal,
                local,
                &commit,
                HookDecision::Allow,
                Some(rule),
                false,
            );
        }
    }

    #[test]
    fn full_local_shell_is_automatic_without_waiving_an_explicit_process_review() {
        // Ordinary local.shell.exec does not set requires_process_approval.
        // Privileged and destructive commands are rejected by shell_risk before
        // this decision. The process flag remains the task-commit review.
        for risk in [
            ShellRisk::Inert,
            ShellRisk::LocalRead,
            ShellRisk::LocalWrite,
            ShellRisk::ExternalWrite,
        ] {
            assert!(automatic(
                LocalAccessLevel::FullLocal,
                ProviderPermission::Shell,
                Some(risk),
                Some(true),
            ));
        }
        let args = Value::Null;
        let process = revision(&args, false, false, true);
        assert!(explicit_review_required(&process, false, false));
        assert_eq!(
            admission_reason(
                ProviderPermission::Shell,
                LocalAccessLevel::FullLocal,
                false
            ),
            "local_access_level_full"
        );
    }
}
