use super::external_control::{
    ExternalControlProvider, GlobalSteward, MatterControlHost, project_control_output,
};
use crate::{
    BotProfile, BotProfileStore, ProjectError,
    matter::{DetailPage, ListPage, MatterService},
};
use peer_protocol::{
    runtime_harness::RuntimeFrozenIdentity,
    runtime_manifest::{RuntimeAuthMode, RuntimePermissionLevel},
};
use peer_runtime::{
    CancellationToken,
    control_mcp::{ControlBroker, ControlTool, McpScopeSpec, project_control_capabilities},
    harness::{
        ExternalGatewayRequest, ExternalLaunchResources, HarnessRole, RuntimePermissionTranslator,
    },
    manifest::FrozenRuntimeInstance,
    providers::CapabilityProvider,
};
use std::{path::Path, sync::Arc};

pub(crate) struct ExternalTurn<'a> {
    pub home: &'a Path,
    pub workspace: &'a str,
    pub root: &'a Path,
    pub permission: RuntimePermissionTranslator,
    pub conversation: &'a str,
    pub matter: Option<&'a str>,
    /// Supervisor session id when this turn is a Matter run. It is the
    /// directory name under `runs/<run_id>/`.
    pub matter_run_id: Option<&'a str>,
    pub role: HarnessRole,
    /// Live lease and review ports for the global main Bot. Workers leave this
    /// empty, so cross-project steward tools stay unmounted.
    pub steward: Option<GlobalSteward>,
    /// Live supervisor and lease ports for a direct lead Bot's Matter control.
    /// Workers MUST leave this empty so lead Matter dispatch/cancel/resolve
    /// tools stay unmounted.
    pub matter_host: Option<MatterControlHost>,
    /// Host-managed scoped task-branch commit provider for isolated `git_worktree`
    /// external workers with write permission. Always `None` for direct leads,
    /// read-only workers, and non-worktree runs.
    pub task_commit: Option<crate::worktree::TaskCommitProvider>,
    /// Host-derived `VerifiedSiblingWorktreeSet` (never model-supplied).
    pub verified_read_roots: Vec<std::path::PathBuf>,
}

/// Keep this sentence aligned with `DIRECT_LEAD_INSTRUCTIONS` in peer-runtime
/// and starting with `"You are this project's lead."`.
pub(crate) const DIRECT_LEAD_NOTE: &str = "You are this project's lead. Keep the chat responsive. Answer directly and briefly from facts this turn actually observed. Use Peer Control MCP tools listed for this turn to inspect, dispatch, steer, cancel, or settle Peer Matters and background workers; do not use private engine task tools (such as manage_task) for Peer Matters. When dispatch or handoff is available, supply a concise worker_title (10-28 chars in the user's language) stating what this specific worker run will actually do (plain text, no UUIDs, no generic labels like '执行现场'), and write clear goals, key constraints, referenced same-Bot Matter numbers (e.g. #30 — workers can inspect them read-only via listed read tools), and external read-only reference paths into spec_body; summarize key external rules in spec_body when not in FullLocal. Use only tools listed for this turn. Do not invent a tool that is not in that list. Managed goal-plans/worktrees/ belong to their Matter and authorized worker. Use Peer Control to dispatch, inspect, or cancel their work and never directly edit those worktrees with engine file tools.";

pub(crate) const DIRECT_LEAD_CLI_NOTE: &str = "You are this project's lead. Keep the chat responsive. Answer directly and briefly from facts this turn actually observed. Use the managed peer CLI (\"${PEER_CLI_COMMAND:-peer}\" ... --json) via your terminal to inspect, dispatch, steer, cancel, or settle Peer Matters, background workers, worktrees, and groups; do not call legacy mcp/matter_* tools and do not use private engine task tools (such as manage_task) for Peer Matters. When matter dispatch or handoff is available, supply a concise worker_title (10-28 chars in the user's language) stating what this specific worker run will actually do (plain text, no UUIDs, no generic labels like '执行现场'), and write clear goals, key constraints, referenced same-Bot Matter numbers (e.g. #30 — workers can inspect them read-only), and external read-only reference paths into spec_body; summarize key external rules in spec_body when not in FullLocal. Managed goal-plans/worktrees/ belong to their Matter and authorized worker. Use the managed peer CLI to dispatch, inspect, or cancel their work and never directly edit those worktrees with engine file tools.";

const DIRECT_LEAD_NO_MCP_NOTE: &str = "You are this project's lead. Keep the chat responsive. Answer directly and briefly from facts this turn actually observed. Use only tools listed for this turn. Do not invent a tool that is not in that list.";

// This is guidance for the external agent loop. Authority and the final
// public-text requirement remain in the approval and settlement layers.
const DIRECT_DENIAL_NOTE: &str = "For installation or quota questions, use the runtime catalog and project source first. If needed, check executable availability separately. Distinguish ordinary directory metadata from protected content. Do not inspect credentials or private engine state. A data directory alone cannot establish installation. After a tool denial, stop that operation and do not retry it, seek a workaround or request broader access. Unless the user stopped the turn, give a new public answer in this turn using only verified results already available. Say what remains unverified if evidence is insufficient. Never claim a denied or failed operation succeeded. A progress update before the denial is not a final answer.";

const EXTERNAL_MATTER_CONTEXT_MAX_BYTES: usize = 2048;
fn direct_context_note(
    role: HarnessRole,
    matter_thread: bool,
    global: bool,
    plan: Option<&peer_runtime::harness::ControlPlan>,
) -> Option<String> {
    if !matches!(role, HarnessRole::Direct) || matter_thread {
        return None;
    }
    use peer_runtime::harness::ControlSurfaceMode;
    let dispatch = plan.filter(|p| p.tools().contains(&ControlTool::MatterDispatch));
    let role_note = if global {
        "You are the global Peer Bot. Use only the tools listed for this turn. Cross-project actions require their own authorization."
    } else {
        match dispatch.map(|p| p.mode()) {
            Some(ControlSurfaceMode::CliFirst) => DIRECT_LEAD_CLI_NOTE,
            Some(ControlSurfaceMode::FullMcp) => DIRECT_LEAD_NOTE,
            _ => DIRECT_LEAD_NO_MCP_NOTE,
        }
    };
    let mut notes = vec![
        role_note,
        peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE,
        peer_policy::ANTI_LAZY_ESCALATION_RULE,
        peer_policy::LEAD_ANTI_PASSTHROUGH_RULE,
    ];
    if !global {
        notes.push(peer_policy::WORKER_FOLLOWUP_DISPATCH_RULE);
    }
    notes.push(DIRECT_DENIAL_NOTE);
    Some(notes.join("\n"))
}

pub(crate) struct ObservedLaunch {
    launch: ExternalLaunchResources,
    home: std::path::PathBuf,
    workspace: String,
    run: String,
    attempt: String,
}

impl ObservedLaunch {
    pub fn model(&self) -> Option<&str> {
        self.launch.model()
    }
    pub fn run<T>(
        self,
        future: impl std::future::Future<Output = T>,
    ) -> impl std::future::Future<Output = T> {
        self.launch.run_observed(
            move || {
                crate::orchestration::services::event_waits::process::started(
                    &self.home,
                    &self.workspace,
                    &self.run,
                    &self.attempt,
                )
            },
            future,
        )
    }
}

pub(crate) struct ExternalLaunch {
    pub resources: ObservedLaunch,
    pub control: Option<ControlProjection>,
    pub context_note: Option<String>,
}

pub(crate) fn with_context_note(note: Option<&str>, prompt: String) -> String {
    match note {
        Some(note) => format!("{note}\n\n{prompt}"),
        None => prompt,
    }
}

impl ExternalTurn<'_> {
    pub async fn launch_resources(
        &self,
        instance: &FrozenRuntimeInstance,
        identity: &RuntimeFrozenIdentity,
        cancel: &CancellationToken,
    ) -> Result<ExternalLaunch, ProjectError> {
        let role = match self.role {
            HarnessRole::Direct => "project_agent",
            HarnessRole::Worker => "work_session",
        };
        let model = if instance.instance.settings.auth_mode == RuntimeAuthMode::PeerGateway {
            let profile = BotProfileStore::new(self.home).read_strict(self.workspace)?;
            Some(
                peer_runtime::model_catalog::resolve_role_model(
                    self.home,
                    role,
                    profile.as_ref().and_then(|p| p.model_policy.as_ref()),
                    None,
                    identity.model.as_deref(),
                    None,
                    false,
                )
                .map_err(|error| ProjectError::code(error.code))?
                .selection,
            )
        } else {
            None
        };
        if peer_runtime::harness::requires_login(instance).await {
            return Err(ProjectError::new(
                "runtime_login_before_launch",
                "请在设置的执行引擎页面登录后重新发送。 / Sign in under Settings / Engines before sending again.",
            ));
        }
        if matches!(self.role, HarnessRole::Direct)
            && let Some(t) = super::logical::current(self.conversation)
        {
            if cancel.is_cancelled() {
                return Err(ProjectError::code("CANCELLED"));
            }
            t.external_launch()?;
        }
        let mut launch = ExternalLaunchResources::prepare(
            ExternalGatewayRequest {
                home: self.home,
                conversation: self.conversation,
                workspace: self.workspace,
                matter: self.matter,
                role,
                instance,
                identity,
                model_selection: model.as_ref(),
            },
            cancel,
        )
        .await
        .map_err(ProjectError::code)?;
        let profile = BotProfileStore::new(self.home).read_strict(self.workspace)?;
        let is_global = profile.as_ref().is_some_and(BotProfile::is_global);
        let isolated = super::logical::current(self.conversation).is_some_and(|t| t.isolated_wake);
        let verifier = matches!(self.role, HarnessRole::Worker)
            && self.matter.is_none()
            && self.matter_run_id.is_none();
        let excluded = isolated
            || verifier
            || instance.manifest().category
                == peer_protocol::runtime_manifest::RuntimeCategory::Builtin;
        let base_note = direct_context_note(self.role, self.matter.is_some(), is_global, None);
        let matter_summary = (!isolated)
            .then(|| self.render_external_matter_context())
            .flatten();
        let context_note = compose_context_note(base_note.as_deref(), matter_summary.as_deref());
        let observe = |launch| ObservedLaunch {
            launch,
            home: self.home.to_owned(),
            workspace: self.workspace.into(),
            run: self.matter_run_id.unwrap_or(&identity.run_id).into(),
            attempt: identity.attempt_id.clone(),
        };
        if excluded {
            return Ok(ExternalLaunch {
                resources: observe(launch),
                control: None,
                context_note,
            });
        }
        let mut allowed_tools = std::collections::BTreeSet::from([
            ControlTool::WorkspaceRead,
            ControlTool::WorkspaceList,
            ControlTool::WorkspaceSearch,
            ControlTool::GitQuery,
            ControlTool::ReadOnlyExec,
        ]);
        let policy = crate::memory::policy::effective_memory_policy(self.home, self.workspace);
        if policy.use_memory {
            allowed_tools.insert(ControlTool::MemoryRead);
        }
        let permission_tier = match self.permission {
            RuntimePermissionTranslator::ReadOnly => RuntimePermissionLevel::Readonly,
            RuntimePermissionTranslator::Ask => RuntimePermissionLevel::Ask,
            RuntimePermissionTranslator::AutoWorkspace => RuntimePermissionLevel::AutoWorkspace,
            RuntimePermissionTranslator::FullAccess => RuntimePermissionLevel::FullAccess,
        };
        let is_direct = matches!(self.role, HarnessRole::Direct);
        let matter_host = is_direct.then(|| self.matter_host.clone()).flatten();
        let lead_write = matter_host.as_ref().is_some_and(|h| {
            h.holds_lease && h.control != super::external_control::LeadControl::Denied
        });
        if is_direct {
            allowed_tools.insert(ControlTool::MatterList);
            allowed_tools.insert(ControlTool::MatterRead);
            allowed_tools.insert(ControlTool::MatterDiagnostics);
            if permission_tier != RuntimePermissionLevel::Readonly && lead_write {
                allowed_tools.insert(ControlTool::MatterDispatch);
                allowed_tools.insert(ControlTool::MatterPost);
                allowed_tools.insert(ControlTool::MatterCancel);
                allowed_tools.insert(ControlTool::MatterResolve);
                allowed_tools.insert(ControlTool::MatterHandoffRun);
            }
        } else if self.matter.is_some() {
            allowed_tools.insert(ControlTool::MatterList);
            allowed_tools.insert(ControlTool::MatterRead);
            allowed_tools.insert(ControlTool::MatterDiagnostics);
        }
        if permission_tier != RuntimePermissionLevel::Readonly {
            if policy.allows_collection() && (!is_direct || lead_write) {
                allowed_tools.insert(ControlTool::MemoryPropose);
            }
            if !is_direct && self.matter.is_some() {
                allowed_tools.insert(ControlTool::MatterUpdate);
                allowed_tools.insert(ControlTool::MatterPost);
                allowed_tools.insert(ControlTool::MatterSubmit);
                if self.task_commit.is_some() {
                    allowed_tools.insert(ControlTool::CommitTaskChanges);
                }
            }
        }
        let run_id = self
            .matter_run_id
            .unwrap_or(identity.run_id.as_str())
            .to_owned();
        let mut scope = McpScopeSpec {
            group_principal: None,
            bot_id: self.workspace.into(),
            workspace_id: self.workspace.into(),
            run_id: run_id.clone(),
            attempt_id: identity.attempt_id.clone(),
            instance_id: instance.instance.settings.instance_id.clone(),
            role: self.role,
            matter_id: self.matter.map(str::to_owned),
            session_id: Some(self.conversation.into()),
            spec_path: self.matter.and_then(|id| {
                peer_store::MatterFiles::new(self.home)
                    .managed_path(id, "spec.md")
                    .ok()
                    .map(|path| path.display().to_string())
            }),
            report_target_path: self
                .matter
                .and_then(|id| {
                    peer_store::MatterFiles::new(self.home)
                        .managed_path(id, &format!("runs/{run_id}/report.md"))
                        .ok()
                        .map(|path| path.display().to_string())
                })
                .or_else(|| Some(format!("runs/{run_id}/report.md"))),
            allowed_tools,
            permission_tier,
            allow_global_memory: is_global,
            mail: None,
        };
        if is_global && self.steward.is_some() {
            scope.allowed_tools.insert(ControlTool::GlobalBotsList);
            scope.allowed_tools.insert(ControlTool::GlobalBotInspect);
            if lead_write && permission_tier != RuntimePermissionLevel::Readonly {
                scope.allowed_tools.insert(ControlTool::GlobalBotCreate);
                scope.allowed_tools.insert(ControlTool::RoutineManage);
            }
            let recipients = mail_recipients(self.home, self.workspace);
            if lead_write
                && permission_tier != RuntimePermissionLevel::Readonly
                && !recipients.is_empty()
            {
                scope.mail = Some(peer_runtime::control_mcp::MailScope {
                    allowed_recipients: recipients,
                    parent_delivery_id: None,
                    hop_count: 0,
                    max_hops: 3,
                });
                scope.allowed_tools.insert(ControlTool::InterBotMail);
            }
        }
        if let Some(host) = &matter_host
            && host.holds_lease
            && host.control != super::external_control::LeadControl::Denied
        {
            if scope.matter_id.is_none()
                && !host.anchors.is_empty()
                && matches!(self.role, HarnessRole::Direct)
                && let Some(access) =
                    super::logical::current(self.conversation).and_then(|t| t.group_access)
            {
                scope.group_principal = Some(self.workspace.into());
                scope.session_id = None;
                scope
                    .allowed_tools
                    .extend([ControlTool::GroupList, ControlTool::GroupRead]);
                if access.writes() && permission_tier != RuntimePermissionLevel::Readonly {
                    scope
                        .allowed_tools
                        .extend([ControlTool::GroupSend, ControlTool::GroupCreate]);
                }
            }
            if scope.matter_id.is_none()
                && super::logical::current(self.conversation).is_some_and(|t| t.roster_user)
                && !host.anchors.is_empty()
            {
                scope.allowed_tools.insert(ControlTool::BotRosterList);
                if permission_tier != RuntimePermissionLevel::Readonly {
                    scope
                        .allowed_tools
                        .extend([ControlTool::BotRosterUpsert, ControlTool::BotRosterRemove]);
                }
            }
            scope.allowed_tools.extend([
                ControlTool::HostLeaseStatus,
                ControlTool::ProjectSearch,
                ControlTool::MailInbox,
                ControlTool::BusListBots,
                ControlTool::WaitList,
                ControlTool::WaitShow,
            ]);
            scope
                .allowed_tools
                .extend(peer_runtime::control_mcp::installed().filter(|tool| {
                    tool.wire_name().starts_with("work")
                        && (tool.is_read_only()
                            || permission_tier != RuntimePermissionLevel::Readonly)
                }));
            if scope.mail.is_none() {
                scope.mail = Some(peer_runtime::control_mcp::MailScope {
                    allowed_recipients: mail_recipients(self.home, self.workspace),
                    parent_delivery_id: None,
                    hop_count: 0,
                    max_hops: 3,
                });
            }
            if permission_tier != RuntimePermissionLevel::Readonly {
                scope.allowed_tools.extend([
                    ControlTool::MailReply,
                    ControlTool::MailSend,
                    ControlTool::HostLeaseRequest,
                    ControlTool::HostLeaseRelease,
                    ControlTool::BusBroadcast,
                    ControlTool::MatterSpecWrite,
                    ControlTool::WaitCancel,
                    ControlTool::WaitCreate,
                ]);
                if !is_global && ControlTool::MatterAsk.mounted() {
                    scope.allowed_tools.insert(ControlTool::MatterAsk);
                    if super::logical::current(self.conversation)
                        .is_some_and(|t| t.owner_reply.is_some())
                    {
                        scope.allowed_tools.insert(ControlTool::MatterCiteReply);
                    }
                }
                if host.control == super::external_control::LeadControl::UserRequest
                    && !is_global
                    && self.matter.is_none()
                    && !host.anchors.is_empty()
                {
                    scope.allowed_tools.insert(ControlTool::MatterCreate);
                }
            }
        }
        use peer_runtime::harness::{ControlPlan, ControlSurfaceMode};
        let plan = ControlPlan::prepare(instance, &scope, self.root).map_err(|code| {
            ProjectError::new(
                code,
                match code {
                    "runtime_control_empty" => "当前身份没有可用的受控工具，任务尚未发送。",
                    "runtime_control_approval_unavailable" => {
                        "引擎无法安全转交审批，任务尚未发送。"
                    }
                    _ => "引擎没有可用的受控工具连接，请检查引擎配置。任务尚未发送。",
                },
            )
        })?;
        let mode = plan.mode();
        if mode == ControlSurfaceMode::None {
            return Err(ProjectError::code("runtime_control_unavailable"));
        }
        scope.allowed_tools = plan.tools().clone();
        let fingerprint = plan.fingerprint(instance, &scope, is_global).await;
        let capabilities = project_control_capabilities(&scope);
        let base = direct_context_note(self.role, self.matter.is_some(), is_global, Some(&plan));
        let context_note = compose_context_note(base.as_deref(), matter_summary.as_deref());
        let syntax = crate::system_context::external_control_context(&plan);
        let syntax = if scope.allowed_tools.contains(&ControlTool::BotRosterList) {
            crate::subagent_roster::external_context(&syntax, self.home, self.workspace)
        } else {
            syntax
        };

        let context_note = compose_context_note(context_note.as_deref(), Some(&syntax));
        launch
            .mount_plan(
                instance,
                scope,
                Arc::new(ControlBroker::new(project_control_output)),
                plan,
            )
            .await
            .map_err(ProjectError::code)?;
        let provider = ExternalControlProvider {
            logical: super::logical::current(self.conversation),
            workspace_id: self.workspace.into(),
            conversation_id: self.conversation.into(),
            root: self.root.to_owned(),
            role: self.role,
            matter_id: self.matter.map(str::to_owned),
            run_id,
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global,
            steward: self.steward.clone(),
            matter_host,
            task_commit: self.task_commit.clone(),
            verified_read_roots: self.verified_read_roots.clone(),
        };
        Ok(ExternalLaunch {
            resources: observe(launch),
            control: Some(ControlProjection {
                fingerprint,
                capabilities,
                mode,
                provider,
            }),
            context_note,
        })
    }

    pub(crate) fn render_external_matter_context(&self) -> Option<String> {
        if !matches!(self.role, HarnessRole::Direct) {
            return None;
        }
        render_active_matter_summary(self.home, self.workspace)
    }
}

fn compose_context_note(base: Option<&str>, matter_summary: Option<&str>) -> Option<String> {
    match (base, matter_summary) {
        (Some(base), Some(summary)) => Some(format!("{base}\n{summary}")),
        (Some(base), None) => Some(base.to_owned()),
        (None, Some(summary)) => Some(summary.to_owned()),
        (None, None) => None,
    }
}

pub(crate) fn render_active_matter_summary(home: &Path, workspace: &str) -> Option<String> {
    let service = MatterService::new(home);
    let listed = service
        .list(
            workspace,
            &ListPage {
                limit: Some(8),
                ..Default::default()
            },
        )
        .ok()?;
    let rows: Vec<_> = ["needsYou", "active"]
        .into_iter()
        .flat_map(|group| listed[group].as_array().into_iter().flatten())
        .take(8)
        .collect();
    if rows.is_empty() {
        return None;
    }
    let mut out = String::from("Active Peer Matters (factual host state):");
    for row in rows {
        let number = row["number"].as_u64().unwrap_or(0);
        let matter_id = row["matterId"].as_str().unwrap_or("-");
        let lifecycle = row["lifecycleState"].as_str().unwrap_or("-");
        let status = row["status"].as_str().unwrap_or("-");
        let revision = row["revision"].as_u64().unwrap_or(0);
        let raw_title = row["title"]
            .as_str()
            .unwrap_or("")
            .replace(['\n', '\r', '"'], " ");
        let title: String = raw_title.chars().take(60).collect();
        let mut run_part = row["latestRunHostStatus"]
            .as_str()
            .unwrap_or("none")
            .to_owned();
        let mut report_part = String::from("none");
        if matter_id != "-"
            && let Ok(detail) = service.get(
                workspace,
                matter_id,
                &DetailPage {
                    run_limit: Some(1),
                    activity_limit: Some(1),
                    ..Default::default()
                },
            )
        {
            if let Some(run) = detail["runs"].as_array().and_then(|runs| runs.first()) {
                let run_status = run["hostStatus"]
                    .as_str()
                    .or_else(|| run["state"].as_str())
                    .unwrap_or("unknown");
                let engine = crate::matter::matter_run_engine(run).unwrap_or("unknown");
                let model = run["runtimeIdentity"]["model"]
                    .as_str()
                    .or_else(|| run["model"].as_str())
                    .unwrap_or("");
                run_part = if model.is_empty() {
                    format!("{run_status}/{engine}")
                } else {
                    format!("{run_status}/{engine}:{model}")
                };
            }
            if detail["matter"]["latestReportArtifact"].is_object() {
                report_part = "ready".into();
            }
        }
        let line = format!(
            "\n- #{number} [{lifecycle}/{status}, rev={revision}] \"{title}\" (id={matter_id}, run={run_part}, report={report_part})"
        );
        if out.len() + line.len() > EXTERNAL_MATTER_CONTEXT_MAX_BYTES {
            let suffix = "\n- ...(truncated)";
            if out.len() + suffix.len() <= EXTERNAL_MATTER_CONTEXT_MAX_BYTES {
                out.push_str(suffix);
            }
            break;
        }
        out.push_str(&line);
    }
    if out.len() > EXTERNAL_MATTER_CONTEXT_MAX_BYTES {
        let mut end = EXTERNAL_MATTER_CONTEXT_MAX_BYTES;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    Some(out)
}

fn mail_recipients(home: &Path, self_id: &str) -> std::collections::BTreeSet<String> {
    let profiles = BotProfileStore::new(home);
    let Ok(entries) = crate::ProjectRegistry::new(home).list() else {
        return std::collections::BTreeSet::new();
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            let id = entry.workspace_id;
            if id == self_id {
                return None;
            }
            profiles
                .read(&id)
                .filter(|profile| profile.is_active())
                .map(|_| id)
        })
        .collect()
}

/// The native runner sets these flags after opening a direct turn. External
/// engines share that executor, so a global Peer must opt into once-approval
/// and a remote entry must keep project writes closed.
pub(crate) fn admit_external_direct_turn(
    executor: &mut peer_runtime::conversation_host::DirectTurnToolExecutor<'_>,
    global: bool,
    remote: bool,
) {
    if global {
        executor.require_global_local_approval();
    }
    if remote {
        executor.restrict_remote();
    }
}

pub(crate) struct ControlProjection {
    pub fingerprint: Option<String>,
    pub mode: peer_runtime::harness::ControlSurfaceMode,
    capabilities: Vec<String>,
    provider: ExternalControlProvider,
}

impl ControlProjection {
    pub(crate) fn bind_worker_spec(&mut self, revision: u64, sha: &str) {
        self.provider.spec_binding = Some((revision, sha.to_owned()));
    }

    // The provider is cloned during reserved preflight. Publish the execution
    // fence to those exact projections once, after winning the lease CAS.
    pub(crate) fn bind_worker_lease(&self, epoch: u64, token: i64) -> Result<(), ProjectError> {
        self.provider
            .delivery_authority
            .set((epoch, token))
            .map_err(|_| ProjectError::code("LEASE_REQUIRED"))
    }

    pub(crate) fn has_matter_submit(&self) -> bool {
        self.capabilities
            .iter()
            .any(|id| id == "local.peer_control.matter_submit")
    }

    pub fn include(
        control: Option<&Self>,
        allowed: &mut Vec<String>,
        providers: &mut Vec<Box<dyn CapabilityProvider>>,
    ) {
        if let Some(control) = control {
            allowed.extend(control.capabilities.iter().cloned());
            providers.push(Box::new(control.provider.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_lead_handles_a_tool_denial_inside_the_same_turn() {
        for global in [false, true] {
            let note = direct_context_note(HarnessRole::Direct, false, global, None).unwrap();
            assert_eq!(note.matches("After a tool denial").count(), 1);
            assert!(note.contains("do not retry"));
            assert!(note.contains("new public answer"));
            assert!(note.contains("verified results"));
            assert!(note.contains("check executable availability separately"));
            assert!(note.contains("ordinary directory metadata"));
            assert!(note.contains("Do not inspect credentials"));
        }
        assert!(direct_context_note(HarnessRole::Worker, false, false, None).is_none());
        assert!(direct_context_note(HarnessRole::Direct, true, true, None).is_none());
    }

    #[test]
    fn external_direct_lead_guides_peer_control_matter_tools() {
        assert!(DIRECT_LEAD_NOTE.starts_with("You are this project's lead."));
        assert!(!DIRECT_LEAD_NOTE.contains("matter_list"));
        assert!(!DIRECT_LEAD_NOTE.contains("matter_dispatch"));
        assert!(!DIRECT_LEAD_NOTE.contains("matter_cancel"));
        assert!(DIRECT_LEAD_NOTE.contains(
            "Managed goal-plans/worktrees/ belong to their Matter and authorized worker"
        ));
        assert!(
            DIRECT_LEAD_NOTE.contains("never directly edit those worktrees with engine file tools")
        );
        assert!(!DIRECT_LEAD_NOTE.contains("matter_resolve"));
        assert!(DIRECT_LEAD_NOTE.contains("manage_task"));
        assert!(!DIRECT_LEAD_NOTE.contains("spawn_session"));
        assert!(DIRECT_LEAD_NOTE.contains("facts this turn actually observed"));
        assert!(DIRECT_LEAD_NOTE.contains("Do not invent a tool"));
        assert!(
            direct_context_note(HarnessRole::Direct, false, true, None)
                .unwrap()
                .contains("global Peer Bot")
        );
        assert!(direct_context_note(HarnessRole::Worker, false, true, None).is_none());
        assert!(direct_context_note(HarnessRole::Direct, true, false, None).is_none());
        let prompt = with_context_note(Some(DIRECT_LEAD_NOTE), "Fix the card layout.".into());
        assert!(prompt.starts_with("You are this project's lead."));
        assert!(prompt.ends_with("Fix the card layout."));
    }

    #[test]
    fn active_matter_summary_is_compact_single_block_and_under_2kb() {
        let home = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (record, _) = host
            .bind_workspace(workspace_dir.path(), Some("Peer Dev"))
            .unwrap();
        host.ensure_lease(&record.workspace_id).unwrap();
        let service = MatterService::new(home.path());
        for i in 1..=9 {
            let title = format!(
                "Matter #{i} {}",
                "卡片方案排查与验证任务书标题测试".repeat(3)
            );
            let opened = service
                .matter_dispatch(
                    &record.workspace_id,
                    &serde_json::json!({
                        "operationId": format!("op-summary-{i}"),
                        "title": title,
                        "goal": "Verify compact external summary injection.",
                        "doneMeans": ["Summary stays within budget."],
                        "deliveryContract":"research_report","specBody": "Specification.\n",
                    }),
                )
                .unwrap();
            if i == 9 {
                service
                    .matter_submit(
                        &record.workspace_id,
                        &serde_json::json!({
                            "matterId": opened["matterId"],
                            "operationId": "op-summary-submit-9",
                            "shortSummary": "Ready for review.",
                            "reportBody": "Report content.\n",
                        }),
                        false,
                    )
                    .unwrap();
            }
        }
        let summary = render_active_matter_summary(home.path(), &record.workspace_id)
            .expect("active matters must render a summary");
        assert!(summary.contains("Active Peer Matters"));
        assert!(summary.contains("#9 "));
        assert!(summary.contains("rev="));
        assert!(summary.contains("report=ready"));
        assert!(!summary.contains("/report."));
        assert!(
            !summary.contains("\n\n"),
            "summary must not contain blank lines that split the lead note block: {summary}"
        );
        assert!(
            summary.len() <= EXTERNAL_MATTER_CONTEXT_MAX_BYTES,
            "summary exceeded 2KB budget: {} bytes",
            summary.len()
        );
        let composed = compose_context_note(Some(DIRECT_LEAD_NOTE), Some(&summary)).unwrap();
        assert!(composed.starts_with("You are this project's lead."));
        assert!(!composed.contains("\n\n"));
    }

    #[tokio::test]
    async fn external_launch_mounts_lead_matter_tools_for_direct_and_isolates_worker() {
        let home = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (record, _) = host
            .bind_workspace(workspace_dir.path(), Some("Peer Dev"))
            .unwrap();
        host.ensure_lease(&record.workspace_id).unwrap();
        let epoch = host
            .coordination()
            .lease_epoch(&record.workspace_id)
            .unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .matter_dispatch(
                &record.workspace_id,
                &serde_json::json!({
                    "operationId": "op-launch-1",
                    "title": "Card layout verification",
                    "goal": "Check launch capabilities.",
                    "doneMeans": ["Capabilities match role."],
                    "deliveryContract":"research_report","specBody": "Spec.\n",
                }),
            )
            .unwrap();
        let matter_id = opened["matterId"].as_str().unwrap().to_owned();
        let binding = peer_protocol::runtime_harness::RuntimeBinding {
            kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
            ..Default::default()
        };
        let mut instance = peer_runtime::manifest::RuntimeInstanceStore::new(home.path())
            .freeze(Some(&binding))
            .unwrap();
        // Do not consult a developer's PATH or personal Codex login.
        instance.instance.settings.binary_path =
            Some(home.path().join("missing-codex").display().to_string());
        let identity: RuntimeFrozenIdentity = serde_json::from_value(serde_json::json!({
            "runRuntimeKind": "codex",
            "runtimeInstanceId": "codex-default",
            "runId": "run-launch-1",
            "attemptId": "attempt-launch-1",
            "turnId": "turn-launch-1",
        }))
        .unwrap();
        let cancel = CancellationToken::new();
        let matter_host = MatterControlHost {
            supervisor: std::sync::Arc::clone(host.runner().supervisor()),
            coordination: std::sync::Arc::clone(host.coordination()),
            epoch: epoch.clone(),
            holds_lease: true,
            control: crate::runner::external_control::LeadControl::UserRequest,
            bus_parent: None,
            anchors: vec!["msg-1".into()],
            effects: Default::default(),
        };

        // Codex has no verified sandbox loopback, even when the host allows writes.
        let direct_full = ExternalTurn {
            home: home.path(),
            workspace: &record.workspace_id,
            root: workspace_dir.path(),
            permission: RuntimePermissionTranslator::FullAccess,
            conversation: "conv-direct-1",
            matter: None,
            matter_run_id: None,
            role: HarnessRole::Direct,
            steward: None,
            matter_host: Some(matter_host.clone()),
            task_commit: None,
            verified_read_roots: Vec::new(),
        }
        .launch_resources(&instance, &identity, &cancel)
        .await
        .unwrap();
        let note = direct_full
            .context_note
            .as_deref()
            .expect("direct turn must have context_note");
        assert!(note.starts_with("You are this project's lead."));
        assert!(note.contains("#1 "));
        assert!(note.contains("Card layout verification"));
        assert_eq!(
            direct_full.control.unwrap().mode,
            peer_runtime::harness::ControlSurfaceMode::CliFirst
        );
        assert!(note.contains("managed peer CLI"));
        assert!(note.contains("PEER_CLI_COMMAND"));

        // Direct + ReadOnly: only matter_list and matter_read are exposed.
        let direct_ro = ExternalTurn {
            home: home.path(),
            workspace: &record.workspace_id,
            root: workspace_dir.path(),
            permission: RuntimePermissionTranslator::ReadOnly,
            conversation: "conv-direct-2",
            matter: None,
            matter_run_id: None,
            role: HarnessRole::Direct,
            steward: None,
            matter_host: Some(matter_host.clone()),
            task_commit: None,
            verified_read_roots: Vec::new(),
        }
        .launch_resources(&instance, &identity, &cancel)
        .await
        .unwrap();
        let ro_caps = &direct_ro.control.as_ref().unwrap().capabilities;
        assert!(
            ro_caps
                .iter()
                .any(|c| c == "local.peer_control.matter_list")
        );
        assert!(
            ro_caps
                .iter()
                .any(|c| c == "local.peer_control.matter_read")
        );
        for forbidden in [
            "local.peer_control.matter_dispatch",
            "local.peer_control.matter_post",
            "local.peer_control.matter_cancel",
            "local.peer_control.matter_resolve",
            "local.peer_control.matter_handoff_run",
        ] {
            assert!(
                !ro_caps.iter().any(|c| c == forbidden),
                "direct ReadOnly must not expose {forbidden}: {ro_caps:?}"
            );
        }

        // Worker: even if a caller passes Some(matter_host), ExternalTurn strips it
        // and exposes ZERO Lead Matter tools and NO context_note.
        let worker = ExternalTurn {
            home: home.path(),
            workspace: &record.workspace_id,
            root: workspace_dir.path(),
            permission: RuntimePermissionTranslator::FullAccess,
            conversation: "conv-worker-1",
            matter: Some(&matter_id),
            matter_run_id: Some("run-worker-1"),
            role: HarnessRole::Worker,
            steward: None,
            matter_host: Some(matter_host),
            task_commit: None,
            verified_read_roots: Vec::new(),
        }
        .launch_resources(&instance, &identity, &cancel)
        .await
        .unwrap();
        let note = worker.context_note.unwrap();
        assert!(note.contains("matter submit") && !note.contains("matter dispatch"));
        assert!(worker.control.unwrap().has_matter_submit());
    }
}
