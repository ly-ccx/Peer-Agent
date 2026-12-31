//! Capability Provider -> Manifest -> immutable Runtime Projection -> effect.
//! The model selects an alias in a projection, never a Provider or permission.
use crate::{
    CancellationToken,
    capability::{CapabilityError as HostError, ProviderPermission, ShellRisk as HostShellRisk},
    input_diagnostic::{InputDiagnostic, PrepareError},
};
use peer_protocol::ExecutionResourceScope;
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
pub mod browser;
mod file;
mod selected_folder;
#[cfg(test)]
pub(crate) use file::SCANNED_DIRECTORIES;
pub(crate) use file::matches_reviewed_file;
pub(crate) use file::matter_read_alias;
pub(crate) use file::mounted_attachment_read;
pub use selected_folder::SelectedFolder;
mod git;
pub(crate) mod goal;
mod mcp;
pub(crate) mod plan;
mod projection;
pub use projection::RuntimeMode;
pub(crate) mod shell;
pub(crate) mod write_scope;
pub use write_scope::WriteScope;
mod skill;
pub(crate) use skill::PREFIX as SKILL_PREFIX;
pub use skill::{skill_id, wire_skill_name};
mod tool_artifact;
pub(crate) mod tool_security;
mod web;
pub use crate::effect_admission::EffectAdmission;
pub(crate) use crate::recorder::group_absent;
#[cfg(windows)]
pub(crate) use shell::windows_shell_command;
pub(crate) use shell::{
    background_start_fields, restore_background_start_fields, shell_stop_outcome,
};
pub(crate) mod interaction;
pub(crate) mod local_access;
pub use local_access::{literal_in_roots, literal_target, target_action};
pub(crate) mod shell_risk;
#[cfg(test)]
mod tests;
pub struct EffectOutcome {
    pub status: &'static str,
    pub output: Value,
    pub error: Option<&'static str>,
    pub input_diagnostic: Option<Box<InputDiagnostic>>,
    pub artifacts: Vec<String>,
    pub ended: bool,
    pub materialization: Option<peer_store::ResourceIdentity>,
    /// Trusted Provider observation that the capability request was not issued.
    /// Never decode this from output. A started connection still requires drain.
    pub not_dispatched: bool,
}
impl EffectOutcome {
    pub fn invalid_input(diagnostic: InputDiagnostic) -> Self {
        let mut outcome = Self::not_dispatched(diagnostic.code);
        outcome.input_diagnostic = Some(Box::new(diagnostic));
        outcome
    }

    pub fn tool_error(&self) -> Option<Value> {
        self.error.map(|code| {
            self.input_diagnostic.as_deref().map_or_else(
                || json!({"code":code,"message":HostError::failure_message_for(code).unwrap_or(code),"recoverable":true}),
                InputDiagnostic::tool_error,
            )
        })
    }

    pub fn not_dispatched(code: &'static str) -> Self {
        let mut result = Self::failed(code);
        result.not_dispatched = true;
        if code == "CANCELLED" {
            result.status = "cancelled";
        }
        result
    }
    pub fn failed(code: &'static str) -> Self {
        Self {
            status: "failed",
            output: json!({}),
            error: Some(code),
            artifacts: vec![],
            ended: true,
            materialization: None,
            input_diagnostic: None,
            not_dispatched: false,
        }
    }
}
pub type ProviderProgress = Arc<std::sync::OnceLock<Option<crate::progress::ProgressFact>>>;

pub type EffectFuture = Pin<Box<dyn Future<Output = EffectOutcome> + Send>>;
/// Host-issued correlation facts, never an execution grant. All actual effects
/// require a live response from the separately bound EffectAdmission port.
pub struct ProviderCall {
    pub(crate) foreground: Option<peer_store::matter::v10::ForegroundSession>,
    conversation: String,
    tool_call: String,
    started_at: String,
    pub(crate) browser_owner: Option<browser::BrowserCallAuthority>,
    pub(crate) goal_runner: Option<peer_store::OrdinaryRunner>,
}
impl ProviderCall {
    pub(crate) fn new(conversation: &str, tool_call: &str, started_at: &str) -> Self {
        Self {
            conversation: conversation.into(),
            tool_call: tool_call.into(),
            started_at: started_at.into(),
            foreground: None,
            browser_owner: None,
            goal_runner: None,
        }
    }
    /// Construct a host-issued correlation context for a projected capability call.
    pub fn for_host(conversation: &str, tool_call: &str, started_at: &str) -> Self {
        Self::new(conversation, tool_call, started_at)
    }
    pub fn conversation_id(&self) -> &str {
        &self.conversation
    }
    pub fn tool_call_id(&self) -> &str {
        &self.tool_call
    }
    pub fn started_at(&self) -> &str {
        &self.started_at
    }
}
pub use crate::tool_result_content::ToolOutputKind;
/// Constructed only after the built-in provider has prepared every branch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PreparedReadProof([u8; 32]);
impl PreparedReadProof {
    pub(crate) fn matches(self, args: &Value) -> bool {
        self.0 == crate::sandbox_runtime::digest(args.to_string().as_bytes())
    }
}
pub trait PreparedEffect {
    fn prepared_read(&self) -> Option<PreparedReadProof> {
        None
    }

    fn read_only_diagnostic(&self) -> Option<Value> {
        None
    }

    fn output_kind(&self) -> ToolOutputKind {
        ToolOutputKind::Structured
    }

    fn bind_folder(&mut self, _folder: SelectedFolder, _path: String) -> Result<(), HostError> {
        Err(HostError("folder_reference_unavailable"))
    }
    fn admission(&mut self, _port: crate::effect_admission::EffectAdmission) {}
    fn progress(&self) -> Option<ProviderProgress> {
        None
    }
    fn evidence(&self) -> Option<Value> {
        None
    }
    fn projection(&mut self, _id: &str) {}
    fn args(&self) -> &Value;
    fn working_directory(&self) -> Option<&Path> {
        None
    }
    fn write_scope_facts(&self) -> Option<Value> {
        None
    }
    fn requires_once_approval(&self) -> bool {
        false
    }
    fn requires_scoped_approval(&self) -> bool {
        false
    }
    /// A destructive operation that requires one-time review unless the
    /// local caller holds FullLocal access. The reason is shown to the user.
    fn destructive_review(&self) -> Option<&'static str> {
        None
    }
    fn requires_process_approval(&self) -> bool {
        false
    }
    fn permission(&self) -> ProviderPermission;
    /// A trusted read Provider asks the Host to authorize this concrete target,
    /// and each additional discovered target, before issuing its operation.
    fn read_scope(&self) -> Result<Option<&Path>, HostError> {
        Ok(None)
    }
    fn confined_read_scope(&self) -> Result<Option<&Path>, HostError> {
        self.read_scope()
    }
    /// This provider discovers concrete read targets after the tool's initial
    /// grant, even if no single target was available at preparation time.
    fn discovers_read_scopes(&self) -> bool {
        false
    }
    /// Diagnostic for a target the Host could not resolve before dispatch.
    fn read_path_unavailable(&self) -> &'static str {
        "file_unavailable"
    }
    fn risk(&self) -> Option<HostShellRisk> {
        None
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError>;
    fn handle_metadata(&self) -> Option<Value> {
        None
    }
    fn handle(&self) -> Option<&str> {
        None
    }
    /// A fixed local command must journal its spawn intent and real child
    /// identity through the Host before its owned completion can settle.
    fn owned_command(&self) -> bool {
        false
    }
    fn background_shell(&self) -> bool {
        false
    }
    fn foreground_shell(&self) -> bool {
        false
    }
    /// Start owns a future, not permission. Before open/rename/spawn the actual
    /// worker must obtain fresh admission from its Host-bound control port.
    fn start(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError>;
}
pub trait CapabilityProvider {
    fn legacy_screenshot(&self, _workspace: &Path, _args: &Value) -> Result<Value, HostError> {
        Err(HostError("legacy_browser_target_unavailable"))
    }
    fn browser_manager(&self) -> Option<Arc<peer_browser::managed::TargetManager>> {
        None
    }
    fn manifests(&self) -> Vec<(String, Value)>;
    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError>;

    fn prepare_in_scope(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
        _scope: Option<&write_scope::WriteScope>,
        _read_roots: &[PathBuf],
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        self.prepare_with_diagnostic(capability, args, workspace, home)
    }

    fn prepare_with_diagnostic(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        self.prepare(capability, args, workspace, home)
            .map_err(Into::into)
    }

    fn prepare_folder_read(
        &self,
        _capability: &str,
        _args: Value,
        _workspace: &Path,
        _home: &Path,
        _folder: &SelectedFolder,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        Err(HostError("folder_reference_read_only"))
    }

    fn mount_matter_reads(&mut self, _root: &Path) {}

    fn mount_attachment_reads(&mut self, _root: &Path) {}
}
pub struct ProjectedTool {
    pub alias: String,
    pub capability: String,
    provider: usize,
    pub manifest: Value,
}
pub struct RuntimeProjection {
    tools: Vec<ProjectedTool>,
    id: String,
}
pub struct ProviderRegistry {
    data_home: Option<PathBuf>,
    pub(crate) browser_targets: Option<Arc<peer_browser::managed::TargetManager>>,
    providers: Vec<Box<dyn CapabilityProvider>>,
    write_scope: Option<write_scope::WriteScope>,
    direct_reads: Vec<PathBuf>,
    folders: Vec<SelectedFolder>,
    matter_reads: Option<PathBuf>,
    attachment_reads: Option<PathBuf>,
    pub(crate) image: file::ImageSlot,
}
#[derive(Clone, Copy)]
pub(crate) enum ShellHostMode {
    OneShot,
    Work,
    Conversation,
    ReadOnlyConversation,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::builtins(false, ShellHostMode::OneShot)
    }
}
impl ProviderRegistry {
    pub(crate) fn add_bot_providers(&mut self) {
        #[cfg(target_os = "macos")]
        self.register(Box::new(file::trash::Provider));
        self.add_browser_if_available(browser::BrowserProvider::available());
    }

    fn add_browser_if_available(&mut self, chromium: bool) {
        let embedded = self
            .data_home
            .as_deref()
            .is_some_and(peer_browser::host_bridge::DesktopRegistration::available);
        if chromium || embedded {
            self.register(Box::<browser::BrowserProvider>::default());
        }
    }
    pub(crate) async fn close_browsers(&self) -> Result<(), HostError> {
        if let Some(manager) = &self.browser_targets {
            manager
                .close_all()
                .await
                .map_err(|_| HostError("browser_cleanup_incomplete"))?;
        }
        Ok(())
    }
    pub fn for_project_agent() -> Self {
        Self::builtins(true, ShellHostMode::OneShot)
    }

    fn builtins(result_reader_in_all_chat_modes: bool, shell_mode: ShellHostMode) -> Self {
        Self {
            browser_targets: None,
            data_home: None,
            write_scope: None,
            direct_reads: Vec::new(),
            folders: Vec::new(),
            matter_reads: None,
            attachment_reads: None,
            image: Default::default(),
            providers: vec![
                Box::<file::FileProvider>::default(),
                Box::new(file::BatchSearchProvider),
                Box::new(web::WebProvider),
                Box::new(git::GitProvider),
                Box::new(shell::ShellProvider::new(shell_mode)),
                Box::new(tool_artifact::ToolArtifactProvider(
                    result_reader_in_all_chat_modes,
                )),
            ],
        }
    }
    pub(crate) fn add_image_reader(&mut self) {
        self.register(Box::new(file::FileProvider::images(self.image.clone())));
    }

    pub fn confine_writes(&mut self, scope: write_scope::WriteScope) {
        self.write_scope = Some(scope);
    }

    pub fn with_readonly_shell_provider(mut self) -> Self {
        let provider = Box::new(shell::ShellProvider::new(
            ShellHostMode::ReadOnlyConversation,
        ));
        if let Some(idx) = self
            .providers
            .iter()
            .position(|p| p.manifests().iter().any(|(alias, _)| alias == "bash"))
        {
            self.providers[idx] = provider;
        } else {
            self.providers.push(provider);
        }
        self
    }

    /// Host-owned read-only roots. Never create a temporary write scope to
    /// run a read-only query and never follow a replacement symlink.
    pub fn mount_direct_reads(&mut self, roots: &[PathBuf]) {
        self.direct_reads = roots
            .iter()
            .filter(|r| peer_policy::current_read_root(r))
            .cloned()
            .collect();
    }

    pub(crate) fn verified_read_roots(&self) -> &[PathBuf] {
        self.write_scope
            .as_ref()
            .map_or(&self.direct_reads, WriteScope::read_roots)
    }

    pub(crate) fn mount_matter_reads(&mut self, root: PathBuf) {
        self.matter_reads = Some(root.clone());
        for provider in &mut self.providers {
            provider.mount_matter_reads(&root);
        }
    }

    pub(crate) fn mount_attachment_reads(&mut self, root: PathBuf) {
        self.attachment_reads = Some(root.clone());
        for provider in &mut self.providers {
            provider.mount_attachment_reads(&root);
        }
    }
    pub(crate) fn write_scope(&self) -> Option<&write_scope::WriteScope> {
        self.write_scope.as_ref()
    }
    pub(crate) fn project_read_only(
        &self,
        worker_diagnostics: bool,
    ) -> Result<RuntimeProjection, HostError> {
        let mut p = self.project_for_mode(RuntimeMode::Goal, None)?;
        p.tools.retain(|t| {
            crate::capability::read_capability(&t.capability)
                || (worker_diagnostics && t.capability == "local.shell.exec")
        });
        p.id = peer_protocol::javascript_json_digest(&json!(
            p.tools.iter().map(|t| &t.manifest).collect::<Vec<_>>()
        ))
        .map_err(|_| HostError("projection_limit"))?;
        Ok(p)
    }
    pub(crate) fn with_extensions(
        snapshot: &peer_store::McpRegistrySnapshot,
        owner: &Value,
        home: &Path,
        credentials: crate::mcp_oauth::CredentialEpoch,
        skills: Arc<peer_store::SkillCatalog>,
        shell_mode: ShellHostMode,
    ) -> Result<Self, HostError> {
        if skills
            .mounted
            .iter()
            .any(|entry| !skill::skill_id(&entry.manifest.id))
        {
            return Err(HostError("skill_identity_invalid"));
        }
        let ordinary = matches!(
            shell_mode,
            ShellHostMode::Conversation | ShellHostMode::ReadOnlyConversation
        );
        let mut registry = Self::builtins(ordinary || !skills.mounted.is_empty(), shell_mode);
        registry.data_home = Some(home.to_owned());
        if !skills.mounted.is_empty() {
            registry
                .providers
                .push(Box::new(skill::SkillProvider(skills)));
        }
        registry.providers.push(Box::new(mcp::McpProvider::new(
            snapshot,
            owner,
            home,
            credentials,
        )?));
        Ok(registry)
    }
    pub(crate) fn add_ordinary_tools(&mut self, mode: RuntimeMode, interactive_user_input: bool) {
        self.providers.push(Box::new(goal::GoalProvider(mode)));
        self.providers
            .push(Box::new(interaction::InteractionProvider::new(
                interactive_user_input,
            )));
    }
    pub(crate) fn add_working_plan_tool(&mut self, epoch: u64) {
        self.providers
            .push(Box::new(plan::PlanProvider::new(epoch)));
    }

    /// Register an additional governed capability provider into this registry.
    /// All tools still pass through `project_for_mode` before becoming model-visible.
    pub fn register(&mut self, mut provider: Box<dyn CapabilityProvider>) {
        if let Some(manager) = provider.browser_manager() {
            if self.browser_targets.is_some() {
                return;
            }
            self.browser_targets = Some(manager);
        }
        if let Some(root) = self.matter_reads.as_deref() {
            provider.mount_matter_reads(root);
        }
        if let Some(root) = self.attachment_reads.as_deref() {
            provider.mount_attachment_reads(root);
        }
        self.providers.push(provider);
    }
    pub fn project(&self) -> Result<RuntimeProjection, HostError> {
        self.project_with_targets(None)
    }
    fn project_with_targets(
        &self,
        allowed: Option<&[String]>,
    ) -> Result<RuntimeProjection, HostError> {
        let mut tools: Vec<ProjectedTool> = Vec::new();
        for (provider, p) in self.providers.iter().enumerate() {
            for (alias, manifest) in p.manifests() {
                let capability: String = manifest["capabilityId"]
                    .as_str()
                    .ok_or(HostError("manifest_invalid"))?
                    .into();
                if let Some(index) = tools.iter().position(|tool| tool.alias == alias) {
                    let prior = &tools[index].capability;
                    let managed = |id: &str| {
                        peer_protocol::browser::BrowserCapability::from_id(id)
                            .is_some_and(|cap| cap.names().0 == alias)
                    };
                    let classic = |id: &str| id.starts_with("local.web.control.");
                    if !(managed(prior) && classic(&capability)
                        || classic(prior) && managed(&capability))
                    {
                        return Err(HostError("projection_alias_conflict"));
                    }
                    // A Classic host with no explicit target selection keeps its own adapter.
                    let select_managed =
                        allowed.is_some_and(|ids| ids.iter().any(|id| managed(id)));
                    if managed(prior) == select_managed {
                        continue;
                    }
                    tools.remove(index);
                }
                let mut manifest = manifest;
                if self.write_scope.is_some() && capability == "local.shell.exec" {
                    manifest["description"] = json!(
                        "Run one governed command from this task's execution root or a task-local cwd. Pipes, &&, ||, cd inside the worktree, and read-only git status/diff/log are allowed. File redirects stay inside the worktree. The origin project may be read when the host mounted it. Shell interpreters, command substitution, redirects outside the worktree, Git metadata changes, and credential paths are blocked. Programs that mutate files (rm, touch, chmod, mv, cp) are not started. Each child process needs explicit approval and runs without an OS filesystem sandbox. Task-local temporary and build paths are supplied through the environment."
                    );
                }
                tools.push(ProjectedTool {
                    alias,
                    capability,
                    provider,
                    manifest,
                })
            }
        }
        let id = peer_protocol::javascript_json_digest(&json!(
            tools.iter().map(|t| &t.manifest).collect::<Vec<_>>()
        ))
        .map_err(|_| HostError("projection_limit"))?;
        Ok(RuntimeProjection { tools, id })
    }
    /// The caller owns the actual turn mode and canonical capability allowlist.
    /// Filtering never grants a visible capability or installs a Provider.
    pub fn project_for_mode(
        &self,
        mode: RuntimeMode,
        allowlist: Option<&[String]>,
    ) -> Result<RuntimeProjection, HostError> {
        self.project_with_targets(allowlist)?
            .restrict(mode, allowlist)
    }
    pub fn prepare(
        &mut self,
        projection: &RuntimeProjection,
        alias: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        self.prepare_with_diagnostic(projection, alias, args, workspace, home)
            .map_err(|err| err.error)
    }

    pub fn prepare_with_diagnostic(
        &mut self,
        projection: &RuntimeProjection,
        alias: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        let tool = projection
            .lookup(alias)
            .ok_or(HostError("tool_not_projected"))?;
        if let Some(folder) = self.selected_folder(&args)? {
            let provider = self
                .providers
                .get(tool.provider)
                .ok_or(HostError("tool_not_projected"))?;
            let mut effect =
                provider.prepare_folder_read(&tool.capability, args, workspace, home, folder)?;
            effect.projection(&projection.id);
            return Ok(effect);
        }
        let read_roots = self
            .write_scope
            .as_ref()
            .map_or(&self.direct_reads[..], WriteScope::read_roots);
        tool_security::check_target(
            &tool.capability,
            &args,
            workspace,
            home,
            self.matter_reads.as_deref(),
            self.attachment_reads.as_deref(),
            read_roots,
        )?;
        let provider = self
            .providers
            .get_mut(tool.provider)
            .ok_or(HostError("tool_not_projected"))?;
        let args = if alias == "browser_screenshot" && tool.capability == "local.browser.observe" {
            provider.legacy_screenshot(workspace, &args)?
        } else {
            args
        };
        let mut effect = provider.prepare_in_scope(
            &tool.capability,
            args,
            workspace,
            home,
            self.write_scope.as_ref(),
            read_roots,
        )?;
        effect.projection(&projection.id);
        Ok(effect)
    }
}
impl RuntimeProjection {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
    pub(crate) fn has_capability(&self, capability: &str) -> bool {
        self.tools.iter().any(|t| t.capability == capability)
    }
    pub(crate) fn capabilities(&self) -> Vec<&str> {
        self.tools
            .iter()
            .map(|tool| tool.capability.as_str())
            .collect()
    }
    pub fn capability(&self, alias: &str) -> Option<&str> {
        self.lookup(alias).map(|tool| tool.capability.as_str())
    }
    fn lookup(&self, alias: &str) -> Option<&ProjectedTool> {
        self.tools
            .iter()
            .find(|tool| tool.alias == alias)
            .or_else(|| {
                (alias == "browser_screenshot")
                    .then(|| {
                        self.tools
                            .iter()
                            .find(|t| t.capability == "local.browser.observe")
                    })
                    .flatten()
            })
    }
    pub(crate) fn tool_names(&self) -> Vec<&str> {
        self.tools.iter().map(|t| t.alias.as_str()).collect()
    }
    pub(crate) fn skill_names(&self) -> Vec<&str> {
        self.tools
            .iter()
            .filter(|tool| tool.capability.starts_with(SKILL_PREFIX))
            .map(|tool| tool.alias.as_str())
            .collect()
    }
    pub fn definitions(&self) -> Value {
        json!(self.tools.iter().map(|t|json!({"type":"function","function":{"name":t.alias,"description":t.manifest["description"],"parameters":t.manifest["inputSchema"]}})).collect::<Vec<_>>())
    }
}
pub(crate) fn canonical_matter_root(home: &Path, matter_id: &str) -> Option<PathBuf> {
    if matter_id.is_empty()
        || matter_id.len() > 160
        || !matter_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    let home = std::fs::canonicalize(home).ok()?;
    let root = home.join("project-runtime").join("matters").join(matter_id);
    (std::fs::canonicalize(&root).ok()? == root && root.is_dir()).then_some(root)
}

fn is_valid_attachment_workspace_id(workspace_id: &str) -> bool {
    let bytes = workspace_id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// Canonical read-only root `<data_home>/project-runtime/<workspace_id>/attachment-files`
/// for one Bot's staged file attachments. Rejects invalid workspace IDs and any symlink
/// along `project-runtime/<workspace_id>/attachment-files`.
pub fn canonical_attachment_files_root(home: &Path, workspace_id: &str) -> Option<PathBuf> {
    if !is_valid_attachment_workspace_id(workspace_id) {
        return None;
    }
    let home = std::fs::canonicalize(home).ok()?;
    let runtime_dir = home.join("project-runtime");
    let ws_dir = runtime_dir.join(workspace_id);
    let root = ws_dir.join("attachment-files");
    for ancestor in [&runtime_dir, &ws_dir, &root] {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return None;
                }
                if std::fs::canonicalize(ancestor).ok().as_deref() != Some(ancestor.as_path()) {
                    return None;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return None,
        }
    }
    Some(root)
}

pub(super) fn resolve(workspace: &Path, input: &str) -> Result<PathBuf, HostError> {
    if input.is_empty() || input.len() > 16384 || input.contains('\0') {
        return Err(HostError("invalid_path"));
    }
    let p = Path::new(input.trim());
    let p = if p.is_absolute() {
        p.to_owned()
    } else {
        workspace.join(p)
    };
    if p.exists() {
        std::fs::canonicalize(p).map_err(|_| HostError("file_unavailable"))
    } else {
        let parent = std::fs::canonicalize(p.parent().ok_or(HostError("invalid_path"))?)
            .map_err(|_| HostError("file_parent_unavailable"))?;
        Ok(parent.join(p.file_name().ok_or(HostError("invalid_path"))?))
    }
}
pub(super) fn validate_shape(args: &Value, keys: &[&str]) -> Result<(), HostError> {
    let obj = args
        .as_object()
        .ok_or(HostError("tool_arguments_invalid"))?;
    if obj.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(HostError("tool_arguments_invalid"));
    }
    Ok(())
}
pub(super) fn string<'a>(args: &'a Value, k: &str) -> Result<&'a str, HostError> {
    args[k].as_str().ok_or(HostError("tool_arguments_invalid"))
}
pub(super) fn file_manifests() -> Value {
    serde_json::from_str(include_str!(
        "../../../packages/protocol/contracts/native-cli/file-manifests.json"
    ))
    .expect("compiled manifest")
}
