//! Core-owned routing and transfer of direct Bot conversations.
use super::*;
use crate::runtime_binding::{check_conversation_override, direct_conversation_owned};
use peer_protocol::{
    ConversationDispatchPhase,
    runtime_harness::{
        ContextHandoffPack, ConversationHandoffOrigin, LockedConversationRuntime, RuntimeBinding,
        RuntimeFrozenIdentity, RuntimeKind,
    },
};
use peer_runtime::{
    context_handoff::{admits_handoff_text, build_context_handoff},
    harness::admit_direct_instance,
    model_catalog::{RoutedRoleTarget, resolve_role_target},
};
use peer_store::HistorySnapshot;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationHandoffRequest {
    pub workspace_id: String,
    pub source_conversation_id: String,
    pub target_instance_id: String,
    pub target_model: Option<String>,
    pub target_effort: Option<String>,
    pub source_revision: Option<String>,
    pub target_revision: Option<u64>,
    pub operation_id: Option<String>,
}

enum RuntimeState {
    Empty,
    Locked(Box<LockedConversationRuntime>),
    LegacyReadonly,
}

fn is_user_conversation_input(row: &Value) -> bool {
    row["role"] == "user"
        && !row["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("lifecycle-readme-") || id.starts_with("resume:"))
}

#[derive(Default)]
struct HistoricalRuntime {
    user_inputs: usize,
    unmatched_inputs: HashSet<String>,
    identity: Option<(RuntimeFrozenIdentity, String)>,
    lock: Option<LockedConversationRuntime>,
    mixed: bool,
}

impl HistoricalRuntime {
    fn observe(&mut self, row: &Value) {
        if is_user_conversation_input(row) {
            self.user_inputs += 1;
            if let Some(anchor) = row["id"].as_str().filter(|id| id.starts_with("input-")) {
                if self.unmatched_inputs.len() < 4096 {
                    self.unmatched_inputs.insert(crate::sha256_json(
                        &json!({"kind":"user","anchors":[anchor],"events":[]}),
                    ));
                } else {
                    self.mixed = true;
                }
            } else {
                self.mixed = true;
            }
            if let Some(raw) = row.get("lockedRuntime") {
                match serde_json::from_value(raw.clone()) {
                    Ok(lock) if self.lock.as_ref().is_none_or(|previous| previous == &lock) => {
                        self.lock = Some(lock);
                    }
                    _ => self.mixed = true,
                }
            }
        }
        if let Some(digest) = row["directIntakeDigest"].as_str() {
            self.unmatched_inputs.remove(digest);
        }
        if !row["directIntakeDigest"].is_string() && row["runtimeProtocol"]["phase"] != "dispatch" {
            return;
        }
        let Some((identity, at)) = row.get("runtimeIdentity").and_then(|value| {
            let identity: RuntimeFrozenIdentity = serde_json::from_value(value.clone()).ok()?;
            Some((identity, row["createdAt"].as_str()?.to_owned()))
        }) else {
            self.mixed = true;
            return;
        };
        if let Some((first, _)) = &self.identity {
            self.mixed |= first.run_runtime_kind != identity.run_runtime_kind
                || first.runtime_instance_id != identity.runtime_instance_id
                || first.manifest_id != identity.manifest_id
                || first.instance_config_fingerprint != identity.instance_config_fingerprint
                || first.account_scope != identity.account_scope
                || first.account_usage_revision != identity.account_usage_revision;
        } else {
            self.identity = Some((identity, at));
        }
    }
}

impl NativeProjectHost {
    pub(crate) fn direct_scope(
        &self,
        workspace: &str,
        conversation: Option<&str>,
    ) -> Result<(BotProfile, String, Value), ProjectError> {
        let profile = self
            .profiles
            .read_strict(workspace)?
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        // None stays on the immutable root. Callers that want the live sibling
        // pass its id, or read `active_conversation_id` after resolution.
        let id = conversation
            .or(profile.agent_conversation_id.as_deref())
            .filter(|id| crate::is_valid_workspace_id(id))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?
            .to_owned();
        let meta = self
            .conversations
            .read_metadata(&id)?
            .metadata
            .filter(|meta| direct_conversation_owned(&profile, &id, meta))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        Ok((profile, id, meta))
    }

    fn direct_workspace_path(&self, workspace: &str) -> Result<PathBuf, ProjectError> {
        let entry = self
            .registry
            .get(workspace)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let path = PathBuf::from(entry.path);
        Ok(path.canonicalize().unwrap_or(path))
    }

    fn thread_runtime(
        &self,
        id: &str,
        target: &ConversationThreadTarget,
        meta: &Value,
        queued: &[ProjectInput],
    ) -> Result<RuntimeState, ProjectError> {
        if let Some(lock) = meta.get("lockedRuntime") {
            return Ok(RuntimeState::Locked(
                serde_json::from_value(lock.clone())
                    .map_err(|_| ProjectError::code("CONVERSATION_RUNTIME_INVALID"))?,
            ));
        }
        if let Some(lock) = queued.iter().find_map(|row| {
            (row.thread_target == *target)
                .then_some(row.locked_runtime.as_ref())
                .flatten()
        }) {
            return Ok(RuntimeState::Locked(Box::new(lock.clone())));
        }
        // The canonical index establishes that a freshly created thread has
        // no committed body. If an uncommitted tail is damaged, preserve its
        // input queue receipt and let the delivery/recovery path diagnose it.
        if meta["messageCount"] == 0
            && meta["contentRevision"] == 0
            && !queued.iter().any(|row| row.thread_target == *target)
        {
            return Ok(RuntimeState::Empty);
        }
        let (facts, _) = self.conversations.fold_committed(
            id,
            HistoricalRuntime::default,
            |facts, row, _| {
                facts.observe(&row);
                Ok(())
            },
        )?;
        if facts.user_inputs == 0 && !queued.iter().any(|row| row.thread_target == *target) {
            return Ok(RuntimeState::Empty);
        }
        if facts.mixed {
            return Ok(RuntimeState::LegacyReadonly);
        }
        if let Some(lock) = facts.lock {
            return Ok(RuntimeState::Locked(Box::new(lock)));
        }
        let Some((identity, at)) = facts.identity.filter(|_| facts.unmatched_inputs.is_empty())
        else {
            return Ok(RuntimeState::LegacyReadonly);
        };
        let instance_id = match identity.runtime_instance_id.as_str() {
            "local:peer" => "peer-builtin",
            "local:codex" => "codex-default",
            "local:claude" => "claude-code-default",
            id => id,
        };
        let Some(manifest_id) = identity.manifest_id else {
            return Ok(RuntimeState::LegacyReadonly);
        };
        let fingerprint = if identity.run_runtime_kind == RuntimeKind::Peer {
            if identity.account_scope.is_none()
                || identity.account_usage_revision.is_none()
                || identity.model_provider_id.is_none()
            {
                return Ok(RuntimeState::LegacyReadonly);
            }
            let account = crate::runtime_binding::read_account_generation(
                &self.data_home,
                identity
                    .model_provider_id
                    .as_deref()
                    .expect("verified provider"),
            )?;
            if account.is_some_and(|current| {
                Some(current.account_scope) == identity.account_scope
                    && Some(current.account_usage_revision) == identity.account_usage_revision
            }) {
                crate::sha256_json(&json!(["peer-builtin"]))
            } else {
                crate::sha256_json(&json!([
                    identity.account_scope,
                    identity.account_usage_revision
                ]))
            }
        } else if let Some(fingerprint) = identity.instance_config_fingerprint {
            let path =
                self.direct_workspace_path(meta["workspaceId"].as_str().unwrap_or_default())?;
            DirectRuntimeSelection::explicit(&self.data_home, instance_id, None, None)
                .ok()
                .filter(|current| {
                    crate::runtime_binding::instance_account_fingerprint(&current.instance, &path)
                        == fingerprint
                        && current.instance.instance.created_at.as_str() <= at.as_str()
                })
                .map_or(fingerprint, |current| current.account_fingerprint(&path))
        } else {
            return Ok(RuntimeState::LegacyReadonly);
        };
        Ok(RuntimeState::Locked(Box::new(LockedConversationRuntime {
            kind: identity.run_runtime_kind,
            instance_id: instance_id.into(),
            manifest_id,
            account_scope_fingerprint: fingerprint,
            locked_at: at,
            handoff_origin: None,
        })))
    }

    pub fn direct_thread_drafts(
        &self,
        workspace: &str,
        conversation: &str,
    ) -> Result<InputDraftStore, ProjectError> {
        let (profile, id, _) = self.direct_scope(workspace, Some(conversation))?;
        let store = InputDraftStore::new(&self.data_home);
        if thread_target(&profile, &id).is_main() {
            Ok(store)
        } else {
            store.for_conversation(&id)
        }
    }

    pub fn direct_thread_projection(
        &self,
        workspace: &str,
        conversation: Option<&str>,
    ) -> Result<Value, ProjectError> {
        let (profile, id, meta) = self.direct_scope(workspace, conversation)?;
        let target = thread_target(&profile, &id);
        let queued = self.inputs.list(workspace)?;
        let state = self.thread_runtime(&id, &target, &meta, &queued)?;
        let mut result = json!({
            "conversationId": id, "runtimeCandidate": meta["runtimeCandidate"],
            "handoffDestinationId": meta["handoffDestinationId"],
        });
        match state {
            RuntimeState::Empty => result["runtimeState"] = json!("empty"),
            RuntimeState::LegacyReadonly => {
                result["runtimeState"] = json!("legacy_mixed_readonly");
            }
            RuntimeState::Locked(lock) => {
                let available = self.direct_workspace_path(workspace).and_then(|path| {
                    DirectRuntimeSelection::for_locked(&self.data_home, &path, &lock, None)
                });
                result["runtimeState"] = json!(if available.is_ok() {
                    "locked"
                } else {
                    "unavailable"
                });
                result["lockedRuntime"] = json!(lock);
                if let Some(binding) = queued
                    .iter()
                    .rev()
                    .find(|row| row.thread_target == target)
                    .and_then(|row| row.runtime_override.as_ref())
                {
                    result["runtimeCandidate"] = json!(binding);
                }
                if let Err(error) = available {
                    result["runtimeDiagnostic"] = json!(error.detail);
                }
            }
        }
        Ok(result)
    }

    pub(super) fn submit_locked_conversation_input(
        &self,
        req: &SubmitInputRequest<'_>,
        conversation: Option<&str>,
        requested: Option<&RuntimeBinding>,
        probe_external: bool,
    ) -> Result<ProjectInput, ProjectError> {
        let (profile, id, _) = self.direct_scope(req.workspace_id, conversation)?;
        let workspace_path = self.direct_workspace_path(req.workspace_id)?;
        let target = thread_target(&profile, &id);
        self.inputs
            .submit_guarded(req, target.clone(), requested, |row, queued| {
                let (profile, _, meta) = self.direct_scope(req.workspace_id, Some(&id))?;
                let state = self.thread_runtime(&id, &target, &meta, queued)?;
                if let (RuntimeState::Locked(locked), Some(requested)) = (&state, requested) {
                    check_conversation_override(locked, requested)?;
                }
                if !meta["handoffDestinationId"].is_null() {
                    return Err(ProjectError::code("CONVERSATION_HANDED_OFF_READONLY"));
                }
                let (locked, selection) = match state {
                    RuntimeState::LegacyReadonly => {
                        return Err(ProjectError::code("CONVERSATION_LEGACY_READONLY"));
                    }
                    RuntimeState::Locked(locked) => {
                        let preference = requested
                            .cloned()
                            .or_else(|| {
                                queued
                                    .iter()
                                    .rev()
                                    .find(|row| row.thread_target == target)
                                    .and_then(|row| row.runtime_override.clone())
                            })
                            .or_else(|| {
                                serde_json::from_value(meta["runtimeCandidate"].clone()).ok()
                            })
                            .filter(|preference| {
                                check_conversation_override(&locked, preference).is_ok()
                            });
                        let selection = DirectRuntimeSelection::for_locked(
                            &self.data_home,
                            &workspace_path,
                            &locked,
                            preference.as_ref(),
                        )?;
                        self.check_direct_input(
                            &profile,
                            &selection,
                            row,
                            probe_external && requested.is_some(),
                        )?;
                        (*locked, selection)
                    }
                    RuntimeState::Empty => {
                        let candidate: Option<RuntimeBinding> =
                            serde_json::from_value(meta["runtimeCandidate"].clone()).ok();
                        let selection = self.new_direct_runtime(
                            &profile,
                            requested.or(candidate.as_ref()),
                            row.attachments.as_ref().is_none_or(Vec::is_empty)
                                && row.attachment_refs.is_empty(),
                        )?;
                        self.check_direct_input(&profile, &selection, row, probe_external)?;
                        let selection = selection.persist_discovered(&self.data_home)?;
                        (
                            selection.conversation_lock(&workspace_path, row.created_at.clone()),
                            selection,
                        )
                    }
                };
                Ok(Some((locked, selection.exact_binding())))
            })
    }

    fn new_direct_runtime(
        &self,
        profile: &BotProfile,
        explicit: Option<&RuntimeBinding>,
        allow_external: bool,
    ) -> Result<DirectRuntimeSelection, ProjectError> {
        let requested = explicit.or(profile.runtime_binding.as_ref());
        if requested.is_none() && allow_external {
            match resolve_role_target(
                &self.data_home,
                "project_agent",
                profile.model_policy.as_ref(),
                None,
            )
            .map_err(|error| ProjectError::new(error.code, error.detail))?
            {
                Some(RoutedRoleTarget::External {
                    binding, instance, ..
                }) => return Ok(DirectRuntimeSelection { binding, instance }),
                Some(RoutedRoleTarget::Peer(_)) => {
                    return DirectRuntimeSelection::resolve(&self.data_home, None, None, false)
                        .map_err(|err| ProjectError::code(err.code));
                }
                None => {}
            }
        }
        DirectRuntimeSelection::resolve(&self.data_home, requested, None, allow_external)
            .map_err(|error| ProjectError::code(error.code))
    }

    fn check_direct_input(
        &self,
        profile: &BotProfile,
        selection: &DirectRuntimeSelection,
        row: &ProjectInput,
        probe_external: bool,
    ) -> Result<(), ProjectError> {
        self.check_direct_target(profile, selection)?;
        if selection.instance.kind() == RuntimeKind::Peer {
            return Ok(());
        }
        if row
            .attachments
            .as_ref()
            .is_some_and(|items| !items.is_empty())
            || !row.attachment_refs.is_empty()
        {
            return Err(ProjectError::code("runtime_attachment_unsupported"));
        }
        if probe_external {
            self.admit_external_target(profile, selection)
                .map_err(|error| {
                    ProjectError::new("CONVERSATION_RUNTIME_REJECTED", error.detail)
                })?;
        }
        Ok(())
    }

    fn check_direct_target(
        &self,
        profile: &BotProfile,
        selection: &DirectRuntimeSelection,
    ) -> Result<(), ProjectError> {
        if !selection.instance.manifest().capabilities.direct_chat {
            return Err(ProjectError::code("runtime_scope_mismatch"));
        }
        if selection.instance.kind() == RuntimeKind::Peer
            && (selection.binding.model.is_some() || selection.binding.effort.is_some())
        {
            peer_runtime::model_catalog::resolve_harness_model(
                &self.data_home,
                "project_agent",
                profile.model_policy.as_ref(),
                &selection.binding,
            )
            .map_err(|error| ProjectError::code(error.code))?;
        }
        Ok(())
    }

    pub fn create_direct_thread(
        &self,
        workspace: &str,
        instance: Option<&str>,
    ) -> Result<Value, ProjectError> {
        let (profile, root, _) = self.direct_scope(workspace, None)?;
        let selection = match instance {
            Some(id) => DirectRuntimeSelection::explicit(&self.data_home, id, None, None)
                .map_err(|error| ProjectError::code(error.code)),
            None => self.new_direct_runtime(&profile, None, true),
        }?;
        self.check_direct_target(&profile, &selection)?;
        if instance.is_some() {
            self.admit_target(&profile, &selection)?;
        }
        let at = now_iso();
        let path = self.direct_workspace_path(workspace)?;
        let selection = selection.persist_discovered(&self.data_home)?;
        let meta = self.conversations.create_direct_conversation(
            &NewProjectConversation {
                id: None,
                title: &profile.display_name,
                workspace_id: workspace,
                workspace_path: path.to_str(),
                role: "project_agent",
                mode: "project_agent",
                parent_conversation_id: None,
                created_at: &at,
            },
            &root,
            &selection.exact_binding(),
            None,
        )?;
        let id = meta["id"]
            .as_str()
            .filter(|id| crate::is_valid_workspace_id(id))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.remember_active_direct_conversation(workspace, id)?;
        Ok(json!({"ok":true,"created":true,"conversationId":id}))
    }

    fn remember_active_direct_conversation(
        &self,
        workspace: &str,
        conversation_id: &str,
    ) -> Result<(), ProjectError> {
        if !crate::is_valid_workspace_id(conversation_id) {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        let mut profile = self
            .profiles
            .read(workspace)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        if profile.active_conversation_id.as_deref() == Some(conversation_id) {
            return Ok(());
        }
        profile.active_conversation_id = Some(conversation_id.to_owned());
        self.profiles.save(profile)?;
        Ok(())
    }

    fn activate_handoff_receipt(
        &self,
        workspace: &str,
        receipt: Value,
    ) -> Result<Value, ProjectError> {
        if receipt["ok"] == true
            && let Some(id) = receipt["conversationId"].as_str()
        {
            self.remember_active_direct_conversation(workspace, id)?;
        }
        Ok(receipt)
    }

    fn admit_target(
        &self,
        profile: &BotProfile,
        runtime: &DirectRuntimeSelection,
    ) -> Result<(), ProjectError> {
        self.check_direct_target(profile, runtime)?;
        if runtime.instance.kind() == RuntimeKind::Peer {
            peer_runtime::model_catalog::resolve_harness_model(
                &self.data_home,
                "project_agent",
                profile.model_policy.as_ref(),
                &runtime.binding,
            )
            .map_err(|error| ProjectError::code(error.code))?;
        }
        self.admit_external_target(profile, runtime)
    }

    fn admit_external_target(
        &self,
        profile: &BotProfile,
        runtime: &DirectRuntimeSelection,
    ) -> Result<(), ProjectError> {
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| ProjectError::code("runtime_admission_unavailable"))?;
        executor
            .block_on(admit_direct_instance(&runtime.instance, &runtime.binding))
            .map_err(|denied| ProjectError::new("HANDOFF_TARGET_UNAVAILABLE", denied.code))?;
        if runtime.instance.kind() != RuntimeKind::Peer {
            let access = crate::verifier::delegated_access(&self.data_home, &profile.workspace_id)?;
            access
                .snapshot()
                .map_err(|error| ProjectError::code(error.0))?;
        }
        Ok(())
    }
}

pub(crate) fn thread_target(profile: &BotProfile, id: &str) -> ConversationThreadTarget {
    if profile.agent_conversation_id.as_deref() == Some(id) {
        ConversationThreadTarget::MainChat
    } else {
        ConversationThreadTarget::Direct(id.to_owned())
    }
}

#[derive(Default)]
struct HandoffFacts {
    goal: String,
    decisions: Vec<String>,
    recent: std::collections::VecDeque<String>,
    questions: Vec<String>,
    files: Vec<String>,
    omitted: bool,
    unsettled: HashMap<String, bool>,
}

impl HandoffFacts {
    fn observe(&mut self, row: &Value) {
        let protocol = &row["runtimeProtocol"];
        if let Some(turn) = row["runtimeIdentity"]["attemptId"].as_str() {
            match (protocol["phase"].as_str(), protocol["status"].as_str()) {
                (Some("dispatch"), _) => {
                    self.unsettled.insert(turn.to_owned(), false);
                }
                (Some("terminal"), Some("effect_unknown" | "unknown_outcome")) => {
                    self.unsettled.insert(turn.to_owned(), true);
                }
                (Some("terminal"), _) => {
                    self.unsettled.remove(turn);
                }
                _ => {}
            }
        }
        let Some(text) = row["content"]
            .as_str()
            .filter(|text| admits_handoff_text(text))
        else {
            return;
        };
        // Only authored public message bodies enter the handoff. Never copy
        // attachments, raw tool results, session IDs or approval metadata.
        if is_user_conversation_input(row) && row["kind"] == "user_input" {
            self.goal = text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or(text)
                .to_owned();
            self.push_recent("User", text);
        } else if row["role"] == "assistant" && row["kind"] == "agent_reply" {
            self.push_recent("Assistant", text);
        } else {
            return;
        }
        for line in text.lines().map(str::trim) {
            if let Some(decision) = ["Decision: ", "决定：", "约定："]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                && self.decisions.len() < 8
                && admits_handoff_text(decision)
            {
                self.decisions.push(decision.to_owned());
            }
            if let Some(path) = ["File: ", "文件："]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                && self.files.len() < 12
                && !self.files.iter().any(|file| file == path)
            {
                self.files.push(path.trim_matches('`').to_owned());
            }
            if (line.ends_with('?') || line.ends_with('？')) && self.questions.len() < 5 {
                self.questions.push(line.to_owned());
            }
        }
    }

    fn push_recent(&mut self, speaker: &str, text: &str) {
        if self.recent.len() == 4 {
            self.recent.pop_front();
            self.omitted = true;
        }
        let excerpt: String = text.chars().take(600).collect();
        self.omitted |= excerpt.len() < text.len();
        self.recent.push_back(format!("{speaker}: {excerpt}"));
    }
}

struct HandoffSource {
    snapshot: HistorySnapshot,
    pack: Option<ContextHandoffPack>,
    blockers: Vec<&'static str>,
    truncated: bool,
    source_instance_id: String,
    source_kind: Option<RuntimeKind>,
    revision: String,
}

impl HandoffSource {
    fn require_settled(&self, revision: &str) -> Result<(), ProjectError> {
        if self.blockers.contains(&"unknown_outcome") {
            return Err(ProjectError::code("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
        }
        if !self.blockers.is_empty() {
            return Err(ProjectError::new(
                "HANDOFF_SOURCE_NOT_SETTLED",
                self.blockers.join(", "),
            ));
        }
        if self.revision != revision {
            return Err(ProjectError::code("HANDOFF_SOURCE_CHANGED"));
        }
        Ok(())
    }
}

fn handoff_file_revisions(
    root: &Path,
    files: &[String],
) -> std::collections::BTreeMap<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    files
        .iter()
        .filter_map(|path| {
            if !peer_runtime::context_handoff::safe_handoff_path(path)
                || path.split('/').any(|part| part.starts_with('.'))
            {
                return None;
            }
            let resolved = root.join(path).canonicalize().ok()?;
            if !resolved.starts_with(root) || !resolved.is_file() {
                return None;
            }
            const LIMIT: u64 = 1024 * 1024;
            let file = fs::File::open(resolved).ok()?;
            if file.metadata().ok()?.len() > LIMIT {
                return None;
            }
            let mut bytes = Vec::new();
            file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
            (bytes.len() as u64 <= LIMIT)
                .then(|| (path.clone(), format!("sha256:{:x}", Sha256::digest(bytes))))
        })
        .collect()
}

impl NativeProjectHost {
    fn inspect_handoff(
        &self,
        profile: &BotProfile,
        id: &str,
        meta: &Value,
        queued: &[ProjectInput],
        pending: bool,
        active: bool,
    ) -> Result<HandoffSource, ProjectError> {
        let (facts, snapshot) =
            self.conversations
                .fold_committed(id, HandoffFacts::default, |facts, row, _| {
                    facts.observe(&row);
                    Ok(())
                })?;
        let mut blockers = Vec::new();
        let execution = self.conversations.read_conversation_execution(id)?;
        if facts.unsettled.values().any(|unknown| *unknown || !active)
            || execution.as_ref().is_some_and(|run| {
                run.pending_tools
                    .iter()
                    .any(|tool| tool.phase == ConversationDispatchPhase::OutcomeUnknown)
            })
        {
            blockers.push("unknown_outcome");
        }
        if active || execution.is_some_and(|run| !run.permits_new_run()) {
            blockers.push("active_run");
        }
        if pending {
            blockers.push("queued_input");
        }
        if !meta["handoffDestinationId"].is_null() {
            blockers.push("already_handed_off");
        }
        if self
            .approvals
            .list(Some(&profile.workspace_id), None)?
            .iter()
            .any(|approval| approval["conversationId"] == id && approval["state"] == "open")
        {
            blockers.push("pending_approval");
        }

        let target = thread_target(profile, id);
        let (source_instance_id, source_kind) =
            match self.thread_runtime(id, &target, meta, queued)? {
                RuntimeState::Locked(lock) => (lock.instance_id, Some(lock.kind)),
                RuntimeState::LegacyReadonly => ("legacy-unverified".into(), None),
                RuntimeState::Empty => ("empty".into(), None),
            };
        let path = self.direct_workspace_path(&profile.workspace_id)?;
        let file_revisions = handoff_file_revisions(&path, &facts.files);
        let drafts = ContextHandoffPack {
            pack_version: peer_runtime::context_handoff::PACK_VERSION,
            source_runtime_instance_id: source_instance_id.clone(),
            source_runtime_kind: source_kind,
            source_attempt_id: None,
            matter_id: None,
            current_goal: facts.goal,
            decisions: facts.decisions,
            touched_files: file_revisions.keys().cloned().collect(),
            file_revisions,
            recent_turns_summary: facts.recent.into_iter().collect::<Vec<_>>().join("\n"),
            open_questions: facts.questions,
            source_links: Vec::new(),
        };
        let pack = build_context_handoff(drafts.clone()).ok();
        let truncated = facts.omitted || pack.as_ref().is_some_and(|pack| pack != &drafts);
        let revision = crate::sha256_json(&json!([snapshot.source_revision, pack]));
        Ok(HandoffSource {
            revision,
            snapshot,
            pack,
            blockers,
            truncated,
            source_instance_id,
            source_kind,
        })
    }

    pub fn preview_conversation_handoff(
        &self,
        request: &ConversationHandoffRequest,
    ) -> Result<Value, ProjectError> {
        let workspace = &request.workspace_id;
        let (profile, id, meta) =
            self.direct_scope(workspace, Some(&request.source_conversation_id))?;
        let thread = thread_target(&profile, &id);
        let source = self
            .inputs
            .with_thread_snapshot(workspace, &thread, |pending, queued| {
                self.inspect_handoff(
                    &profile,
                    &id,
                    &meta,
                    queued,
                    pending,
                    self.conversation_busy(&id),
                )
            })?;
        let target = self.handoff_target(&profile, request, &source.source_instance_id);
        let target_admission = match target {
            Ok(target) => json!({"admitted":true,"revision":target.instance.revision}),
            Err(error) => json!({"admitted":false,"code":error.code,"diagnostic":error.detail}),
        };
        Ok(json!({
            "ok": true, "version": 1, "sourceRevision": source.revision,
            "settled": source.blockers.is_empty(), "blockers": source.blockers,
            "byteLength": source.pack.as_ref().map(pack_bytes), "truncated":source.truncated,
            "pack": source.pack, "targetAdmission": target_admission,
        }))
    }

    fn handoff_target(
        &self,
        profile: &BotProfile,
        request: &ConversationHandoffRequest,
        source_instance: &str,
    ) -> Result<DirectRuntimeSelection, ProjectError> {
        if request.target_instance_id == source_instance {
            return Err(ProjectError::code("HANDOFF_TARGET_SCOPE_MISMATCH"));
        }
        let target = DirectRuntimeSelection::explicit(
            &self.data_home,
            &request.target_instance_id,
            request.target_model.clone(),
            request.target_effort.clone(),
        )
        .map_err(|error| ProjectError::new("HANDOFF_TARGET_UNAVAILABLE", error.code))?;
        if request
            .target_revision
            .is_some_and(|revision| revision != target.instance.revision)
        {
            return Err(ProjectError::code("HANDOFF_TARGET_CHANGED"));
        }
        self.admit_target(profile, &target)?;
        Ok(target)
    }

    pub fn commit_conversation_handoff(
        &self,
        request: &ConversationHandoffRequest,
    ) -> Result<Value, ProjectError> {
        let workspace = &request.workspace_id;
        let operation = request
            .operation_id
            .as_deref()
            .filter(|id| crate::is_valid_workspace_id(id))
            .ok_or_else(|| ProjectError::code("INVALID_INPUT"))?;
        let revision = request
            .source_revision
            .as_deref()
            .filter(|value| (1..=256).contains(&value.len()))
            .ok_or_else(|| ProjectError::code("INVALID_INPUT"))?;
        let (profile, id, _) =
            self.direct_scope(workspace, Some(&request.source_conversation_id))?;
        let target_id = format!(
            "handoff-{}",
            crate::sha256_json(&json!([workspace, operation]))
        );
        let request_key = crate::sha256_json(&json!([
            workspace,
            id,
            revision,
            request.target_revision,
            request.target_instance_id,
            request.target_model,
            request.target_effort,
        ]));
        let receipt = || -> Result<Option<Value>, ProjectError> {
            let target = self.conversations.read_metadata(&target_id)?.metadata;
            target
                .map(|target| {
                    if direct_conversation_owned(&profile, &target_id, &target)
                        && target["handoffRequestKey"] == request_key
                    {
                        Ok(handoff_receipt(&target))
                    } else {
                        Err(ProjectError::code("HANDOFF_OPERATION_CONFLICT"))
                    }
                })
                .transpose()
        };
        if let Some(receipt) = receipt()? {
            return self.activate_handoff_receipt(workspace, receipt);
        }
        let thread = thread_target(&profile, &id);
        // Slow runtime probes run outside the source's input and turn fences.
        // Commit samples both again once the probed target is ready.
        let preflight = self
            .inputs
            .with_thread_snapshot(workspace, &thread, |pending, queued| {
                let (_, _, meta) = self.direct_scope(workspace, Some(&id))?;
                let source = self.inspect_handoff(
                    &profile,
                    &id,
                    &meta,
                    queued,
                    pending,
                    self.conversation_busy(&id),
                )?;
                source.require_settled(revision)?;
                Ok(source)
            });
        let source = match preflight {
            Ok(source) => source,
            Err(error) => {
                if let Some(committed) = receipt()? {
                    return self.activate_handoff_receipt(workspace, committed);
                }
                return Err(error);
            }
        };
        let target = self.handoff_target(&profile, request, &source.source_instance_id)?;
        let at = now_iso();
        let path = self.direct_workspace_path(workspace)?;
        let mut locked = target.conversation_lock(&path, at.clone());
        let committed =
            self.inputs
                .with_thread_snapshot(workspace, &thread, |pending, queued| {
                    if let Some(receipt) = receipt()? {
                        return Ok(receipt);
                    }
                    let (profile, _, meta) = self.direct_scope(workspace, Some(&id))?;
                    let admission = self.admit_conversation(
                        workspace,
                        &id,
                        Some(if profile.is_global() && thread.is_main() {
                            workspace
                        } else {
                            &id
                        }),
                    )?;
                    let source = self.inspect_handoff(
                        &profile,
                        &id,
                        &meta,
                        queued,
                        pending,
                        admission.is_none(),
                    )?;
                    source.require_settled(revision)?;
                    if source.source_instance_id == locked.instance_id {
                        return Err(ProjectError::code("HANDOFF_TARGET_SCOPE_MISMATCH"));
                    }
                    let pack = source
                        .pack
                        .ok_or_else(|| ProjectError::code("HANDOFF_GOAL_UNAVAILABLE"))?;
                    let title = meta["title"]
                        .as_str()
                        .filter(|title| admits_handoff_text(title))
                        .unwrap_or("Bot conversation");
                    locked.handoff_origin = Some(ConversationHandoffOrigin {
                        source_conversation_id: id.to_owned(),
                        source_title: title.to_owned(),
                        source_instance_id: source.source_instance_id,
                        source_kind: source.source_kind,
                        pack_bytes: pack_bytes(&pack),
                        created_at: at.clone(),
                    });
                    if let Some(lock) = admission
                        .as_ref()
                        .and_then(|guard| guard.process_lock.as_ref())
                    {
                        lock.check_owned()?;
                    }
                    let root = profile
                        .agent_conversation_id
                        .as_deref()
                        .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
                    let target = peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
                        .with_revision(target.instance.revision, || {
                            self.conversations.create_direct_conversation(
                                &NewProjectConversation {
                                    id: Some(&target_id),
                                    title,
                                    workspace_id: workspace,
                                    workspace_path: path.to_str(),
                                    role: "project_agent",
                                    mode: "project_agent",
                                    parent_conversation_id: None,
                                    created_at: &at,
                                },
                                root,
                                &target.exact_binding(),
                                Some((&source.snapshot, &locked, &pack, &request_key)),
                            )
                        })
                        .map_err(|error| {
                            ProjectError::new("HANDOFF_TARGET_CHANGED", error.code)
                        })??;
                    Ok(handoff_receipt(&target))
                })?;
        self.activate_handoff_receipt(workspace, committed)
    }
}

fn pack_bytes(pack: &ContextHandoffPack) -> usize {
    serde_json::to_vec(pack)
        .expect("serializable context pack")
        .len()
}

fn handoff_receipt(target: &Value) -> Value {
    json!({
        "ok":true, "version":1,
        "conversationId":target["id"], "lockedRuntime":target["lockedRuntime"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput;
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};

    fn bind() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        NativeProjectHost,
        BotProfile,
    ) {
        let data = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(data.path(), "test", Some(1)).unwrap();
        let (_, profile) = host
            .bind_workspace(workspace.path(), Some("Handoff Bot"))
            .unwrap();
        (data, workspace, host, profile)
    }

    fn input<'a>(workspace: &'a str, id: &'a str, text: &'a str) -> SubmitInputRequest<'a> {
        SubmitInputRequest {
            workspace_id: workspace,
            input_id: id,
            surface: "desktop",
            text,
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        }
    }

    fn install(data: &Path, binary: Option<&Path>) -> RuntimeBinding {
        let store = RuntimeInstanceStore::new(data);
        let mut settings = preset(ManifestCatalog::get("codex").unwrap()).settings;
        settings.binary_path = binary.map(|path| path.to_string_lossy().into_owned());
        let instance_id = settings.instance_id.clone();
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: settings,
            })
            .unwrap();
        RuntimeBinding {
            kind: RuntimeKind::Codex,
            instance_id: Some(instance_id),
            ..Default::default()
        }
    }

    #[test]
    fn two_hosts_cannot_freeze_the_same_thread_to_different_instances() {
        let (data, _directory, host, profile) = bind();
        let second = NativeProjectHost::new(data.path(), "test", Some(1)).unwrap();
        let codex = install(data.path(), None);
        let peer = RuntimeBinding::default();
        let id = &profile.workspace_id;
        let start = std::sync::Barrier::new(2);
        let (first, competing) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                start.wait();
                host.submit_user_input_with_runtime(&input(id, "first", "one"), Some(&peer))
            });
            start.wait();
            let competing =
                second.submit_user_input_with_runtime(&input(id, "competing", "two"), Some(&codex));
            (first.join().unwrap(), competing)
        });
        let (winner, error) = match (first, competing) {
            (Ok(input), Err(error)) | (Err(error), Ok(input)) => (input, error),
            other => panic!("expected one durable acceptance: {other:?}"),
        };
        let locked = winner.locked_runtime.unwrap();
        assert_eq!(error.code, "CONVERSATION_RUNTIME_LOCKED");
        assert!(error.detail.contains(&locked.instance_id));
        assert_eq!(host.inputs.list(id).unwrap().len(), 1);
        let new_default = if locked.kind == RuntimeKind::Peer {
            "codex-default"
        } else {
            "peer-builtin"
        };
        let store = RuntimeInstanceStore::new(data.path());
        store
            .set_default(new_default, store.list().unwrap().revision)
            .unwrap();
        let resumed = host
            .submit_user_input_full(&input(id, "next", "continue"))
            .unwrap();
        assert_eq!(resumed.locked_runtime.unwrap(), locked);
        let retried = second
            .submit_user_input_full(&input(id, &winner.input_id, &winner.text))
            .unwrap();
        assert_eq!(retried.input_id, winner.input_id);
        assert_eq!(host.inputs.list(id).unwrap().len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn global_target_sets_new_thread_engine_without_rebinding_existing_threads() {
        use std::os::unix::fs::PermissionsExt;
        let (data, _workspace, host, profile) = bind();
        let binary = data.path().join("fixture-codex");
        std::fs::write(
            &binary,
            include_bytes!("../../../peer-core-rpc/tests/fixtures/codex-direct.py"),
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        install(data.path(), Some(&binary));
        let workspace = &profile.workspace_id;
        let settings = data.path().join("settings.json");
        std::fs::write(&settings, json!({"modelRouting":{"tiers":{"fast":{
            "primaryTarget":{"runtimeId":"codex-default","modelId":"gpt-5.5","reasoningEffort":"high"}
        }}}}).to_string()).unwrap();

        let thread = host.create_direct_thread(workspace, None).unwrap();
        let id = thread["conversationId"].as_str().unwrap();
        let first = host
            .submit_locked_conversation_input(
                &input(workspace, "route-first", "one"),
                Some(id),
                None,
                false,
            )
            .unwrap();
        assert_eq!(first.locked_runtime.unwrap().kind, RuntimeKind::Codex);
        let binding = first.runtime_override.unwrap();
        assert_eq!(binding.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(binding.effort.as_deref(), Some("high"));

        std::fs::write(&settings, "{}").unwrap();
        let follow_up = host
            .submit_locked_conversation_input(
                &input(workspace, "route-follow-up", "two"),
                Some(id),
                None,
                false,
            )
            .unwrap();
        assert_eq!(follow_up.locked_runtime.unwrap().kind, RuntimeKind::Codex);
        std::fs::write(
            &settings,
            json!({"modelRouting":{"tiers":{"fast":{
                "primaryTarget":{"runtimeId":"codex-default","modelId":"gpt-5.5"}
            }}}})
            .to_string(),
        )
        .unwrap();
        let new_thread = host.create_direct_thread(workspace, None).unwrap();
        let explicit = host
            .submit_locked_conversation_input(
                &input(workspace, "route-explicit", "new"),
                new_thread["conversationId"].as_str(),
                Some(&RuntimeBinding::default()),
                false,
            )
            .unwrap();
        assert_eq!(explicit.locked_runtime.unwrap().kind, RuntimeKind::Peer);
    }

    #[test]
    fn old_intakes_are_derived_without_rewriting_and_mixed_history_stays_read_only() {
        let (data, directory, host, profile) = bind();
        install(data.path(), None);
        let id = profile.agent_conversation_id.as_deref().unwrap();
        let path = directory.path().canonicalize().unwrap();
        let codex =
            DirectRuntimeSelection::explicit(data.path(), "codex-default", None, None).unwrap();
        let at = now_iso();
        let old_input = "input-legacy";
        let digest = crate::sha256_json(&json!({"kind":"user","anchors":[old_input],"events":[]}));
        let identity = json!({
            "runRuntimeKind": "codex", "runtimeInstanceId":"local:codex",
            "manifestId":"codex", "instanceConfigFingerprint":crate::runtime_binding::instance_account_fingerprint(&codex.instance, &path),
            "model":null,"effort":null,"profileRevision":null,"accountScope":null,
            "accountUsageRevision":null,"worktreeId":null,
            "runId":"legacy-turn","turnId":"legacy-turn","attemptId":"legacy-turn",
        });
        for row in [
            json!({"id":old_input,"kind":"user_input","role":"user","content":"A prior turn","createdAt":at}),
            json!({"id":"intake-old","kind":"direct_tool_step","role":"assistant","content":"",
                "createdAt":at,"directIntakeDigest":digest,"runtimeIdentity":identity}),
        ] {
            host.conversations
                .append_message_idempotent(id, &row, &at, None)
                .unwrap();
        }
        let index = data.path().join("conversations/index.jsonl");
        let before = fs::read(&index).unwrap();
        let view = host
            .direct_thread_projection(&profile.workspace_id, Some(id))
            .unwrap();
        assert_eq!(view["runtimeState"], "locked");
        assert_eq!(view["lockedRuntime"]["instanceId"], "codex-default");
        assert_eq!(fs::read(&index).unwrap(), before);
        let mut conflicting = identity;
        conflicting["runtimeInstanceId"] = json!("other-account");
        host.conversations
            .append_message_idempotent(
                id,
                &json!({
                    "id":"intake-other","kind":"direct_tool_step","role":"assistant","content":"",
                    "createdAt":at,"directIntakeDigest":digest,"runtimeIdentity":conflicting,
                }),
                &at,
                None,
            )
            .unwrap();
        let view = host
            .direct_thread_projection(&profile.workspace_id, Some(id))
            .unwrap();
        assert_eq!(view["runtimeState"], "legacy_mixed_readonly");
        assert_eq!(
            host.submit_user_input_full(&input(&profile.workspace_id, "blocked", "new"))
                .unwrap_err()
                .code,
            "CONVERSATION_LEGACY_READONLY"
        );
    }

    #[test]
    fn an_unconfirmed_dispatch_blocks_handoff_before_any_target_admission() {
        let (_data, _directory, host, profile) = bind();
        let source = profile.agent_conversation_id.as_deref().unwrap();
        let at = now_iso();
        host.conversations
            .append_message_idempotent(
                source,
                &json!({
                    "id":"uncertain-dispatch", "kind":"direct_tool_step", "role":"assistant",
                    "content":"", "createdAt":at,
                    "runtimeProtocol":{"phase":"dispatch","status":"dispatched"},
                    "runtimeIdentity":{"attemptId":"still-unconfirmed"},
                }),
                &at,
                None,
            )
            .unwrap();
        let request = ConversationHandoffRequest {
            workspace_id: profile.workspace_id,
            source_conversation_id: source.into(),
            target_instance_id: "not-configured".into(),
            target_model: None,
            target_effort: None,
            source_revision: None,
            target_revision: None,
            operation_id: None,
        };
        let preview = host.preview_conversation_handoff(&request).unwrap();
        assert_eq!(preview["settled"], false);
        assert_eq!(preview["blockers"], json!(["unknown_outcome"]));
        let commit = ConversationHandoffRequest {
            operation_id: Some("unknown-effect".into()),
            source_revision: preview["sourceRevision"].as_str().map(str::to_owned),
            ..request
        };
        assert_eq!(
            host.commit_conversation_handoff(&commit).unwrap_err().code,
            "HANDOFF_BLOCKED_UNKNOWN_OUTCOME"
        );
    }

    #[cfg(unix)]
    #[test]
    fn handoff_preview_and_commit_fence_settlement_revision_and_target() {
        use std::os::unix::fs::PermissionsExt;
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime = runtime.enter();
        let (data, directory, host, profile) = bind();
        let binary = data.path().join("codex");
        fs::write(
            &binary,
            include_bytes!("../../../peer-core-rpc/tests/fixtures/codex-direct.py"),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        install(data.path(), Some(&binary));
        fs::write(directory.path().join("main.rs"), "fn main() {}").unwrap();
        let workspace = &profile.workspace_id;
        let source = profile.agent_conversation_id.as_deref().unwrap();
        host.submit_user_input_full(&input(workspace, "one", "Continue the review.\nDecision: Keep the existing scope.\nFile: main.rs\nWho signs off?")).unwrap();
        let request = ConversationHandoffRequest {
            workspace_id: workspace.clone(),
            source_conversation_id: source.to_owned(),
            target_instance_id: "codex-default".into(),
            target_model: None,
            target_effort: None,
            source_revision: None,
            target_revision: None,
            operation_id: None,
        };
        let pending = host.preview_conversation_handoff(&request).unwrap();
        assert_eq!(pending["settled"], false);
        assert_eq!(pending["blockers"], json!(["queued_input"]));
        host.inputs
            .consume(workspace, source, &host.conversations, true)
            .unwrap();
        host.inputs
            .mark_executed(workspace, &["one".into()], &[], true)
            .unwrap();
        let at = now_iso();
        for (id, content) in [
            ("hidden", "secret-hidden-reasoning"),
            ("credential", "Authorization: Bearer synthetic-key"),
            ("grant", "PermissionGrant old-grant-id"),
        ] {
            host.conversations.append_message_idempotent(source, &json!({
                "id":id, "role":"assistant", "kind": if id == "hidden" { "direct_tool_step" } else { "agent_reply" },
                "content":content,"createdAt":at,
            }), &at, None).unwrap();
        }
        let ready = host.preview_conversation_handoff(&request).unwrap();
        assert_eq!(ready["settled"], true, "{ready}");
        assert_eq!(ready["targetAdmission"]["admitted"], true, "{ready}");
        assert!(
            ready["pack"]["fileRevisions"]["main.rs"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        assert_eq!(
            ready["pack"]["decisions"],
            json!(["Keep the existing scope."])
        );
        let serialized = ready["pack"].to_string();
        assert!(
            !serialized.contains("synthetic-key")
                && !serialized.contains("old-grant-id")
                && !serialized.contains("secret-hidden-reasoning")
        );
        assert_eq!(ready["byteLength"], serialized.len());
        assert!(serialized.len() <= 8192);
        let receipt_request = ConversationHandoffRequest {
            source_revision: ready["sourceRevision"].as_str().map(str::to_owned),
            target_revision: ready["targetAdmission"]["revision"].as_u64(),
            operation_id: Some("handoff-one".into()),
            ..request.clone()
        };
        let index_path = data.path().join("conversations/index.jsonl");
        let index_before = fs::read(&index_path).unwrap();
        let unavailable = ConversationHandoffRequest {
            target_instance_id: "unavailable".into(),
            ..receipt_request.clone()
        };
        assert_eq!(
            host.commit_conversation_handoff(&unavailable)
                .unwrap_err()
                .code,
            "HANDOFF_TARGET_UNAVAILABLE"
        );
        assert_eq!(fs::read(&index_path).unwrap(), index_before);
        fs::write(directory.path().join("main.rs"), "fn main() { loop {} }").unwrap();
        assert_eq!(
            host.commit_conversation_handoff(&receipt_request)
                .unwrap_err()
                .code,
            "HANDOFF_SOURCE_CHANGED"
        );
        fs::write(directory.path().join("main.rs"), "fn main() {}").unwrap();
        let receipt = host.commit_conversation_handoff(&receipt_request).unwrap();
        let new_id = receipt["conversationId"].as_str().unwrap();
        assert_ne!(source, new_id);
        assert_eq!(
            host.commit_conversation_handoff(&receipt_request).unwrap(),
            receipt
        );
        assert_eq!(
            host.direct_thread_projection(workspace, Some(source))
                .unwrap()["handoffDestinationId"],
            new_id
        );
        assert_eq!(
            host.direct_thread_projection(workspace, Some(new_id))
                .unwrap()["lockedRuntime"]["instanceId"],
            "codex-default"
        );
        assert_eq!(
            host.submit_user_input_full(&input(workspace, "closed", "stop"))
                .unwrap_err()
                .code,
            "CONVERSATION_HANDED_OFF_READONLY"
        );
        let stored = host.profiles().read(workspace).unwrap();
        assert_eq!(stored.agent_conversation_id.as_deref(), Some(source));
        assert_eq!(stored.active_conversation_id.as_deref(), Some(new_id));
        let archived = host
            .conversations
            .read_committed(source, None, 1024 * 1024)
            .unwrap();
        assert!(archived.history.messages.iter().any(|row| {
            row["content"]
                .as_str()
                .unwrap_or("")
                .contains("Continue the review")
        }));
        drop(host);
        let restarted = NativeProjectHost::new(data.path(), "restart", Some(1)).unwrap();
        let stored = restarted.profiles().read(workspace).unwrap();
        assert_eq!(stored.agent_conversation_id.as_deref(), Some(source));
        assert_eq!(stored.active_conversation_id.as_deref(), Some(new_id));
    }

    #[cfg(unix)]
    #[test]
    fn global_peer_uses_external_engines_and_keeps_its_protected_root() {
        use std::os::unix::fs::PermissionsExt;
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime = runtime.enter();
        let data = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(data.path(), "test", Some(1)).unwrap();
        let global = host.ensure_global_bot().unwrap();
        let binary = data.path().join("codex");
        fs::write(
            &binary,
            include_bytes!("../../../peer-core-rpc/tests/fixtures/codex-direct.py"),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let codex = install(data.path(), Some(&binary));
        let workspace = global.workspace_id.clone();
        let root = host.direct_workspace_path(&workspace).unwrap();
        assert!(crate::global_bot::non_git_sandbox(data.path(), &root));
        let created = host
            .create_direct_thread(&workspace, Some("codex-default"))
            .unwrap();
        let thread = created["conversationId"].as_str().unwrap().to_owned();
        let locked = host
            .submit_conversation_input(
                &input(&workspace, "external", "Review the sandbox notes."),
                Some(&thread),
                Some(&codex),
            )
            .unwrap();
        assert_eq!(locked.locked_runtime.unwrap().kind, RuntimeKind::Codex);
        let main = global.profile.agent_conversation_id.clone().unwrap();
        host.inputs
            .consume_with_route(&workspace, &host.conversations, true, |input| {
                Ok(input.thread_target.conversation(&main).to_owned())
            })
            .unwrap();
        host.inputs
            .mark_executed(&workspace, &["external".into()], &[], true)
            .unwrap();
        let to_peer = ConversationHandoffRequest {
            workspace_id: workspace.clone(),
            source_conversation_id: thread,
            target_instance_id: "peer-builtin".into(),
            target_model: None,
            target_effort: None,
            source_revision: None,
            target_revision: None,
            operation_id: None,
        };
        let ready = host.preview_conversation_handoff(&to_peer).unwrap();
        assert_eq!(ready["settled"], true, "{ready}");
        assert_ne!(
            ready["targetAdmission"]["code"], "HANDOFF_TARGET_SCOPE_MISMATCH",
            "{ready}"
        );
        host.submit_conversation_input(
            &input(&workspace, "main", "Stay with Peer Core."),
            Some(&main),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        host.inputs
            .consume(&workspace, &main, &host.conversations, true)
            .unwrap();
        host.inputs
            .mark_executed(&workspace, &["main".into()], &[], true)
            .unwrap();
        let to_codex = ConversationHandoffRequest {
            workspace_id: workspace.clone(),
            source_conversation_id: main,
            target_instance_id: "codex-default".into(),
            target_model: None,
            target_effort: None,
            source_revision: None,
            target_revision: None,
            operation_id: Some("global-to-codex".into()),
        };
        let preview = host.preview_conversation_handoff(&to_codex).unwrap();
        assert_eq!(preview["settled"], true, "{preview}");
        assert_eq!(preview["targetAdmission"]["admitted"], true, "{preview}");
        let committed = host
            .commit_conversation_handoff(&ConversationHandoffRequest {
                source_revision: preview["sourceRevision"].as_str().map(str::to_owned),
                target_revision: preview["targetAdmission"]["revision"].as_u64(),
                ..to_codex
            })
            .unwrap();
        assert_eq!(committed["ok"], true, "{committed}");
        assert_eq!(
            host.delete_bot_prepare(&workspace, false).unwrap()["code"],
            crate::BUILTIN_GLOBAL_BOT_PROTECTED
        );
    }

    #[test]
    fn create_direct_thread_persists_the_active_conversation_without_moving_the_root() {
        let (data, _workspace, host, profile) = bind();
        let root = profile.agent_conversation_id.clone().unwrap();
        let workspace = profile.workspace_id.clone();
        let created = host.create_direct_thread(&workspace, None).unwrap();
        assert_eq!(created["ok"], true);
        let new_id = created["conversationId"].as_str().unwrap();
        assert_ne!(new_id, root);
        let stored = host.profiles().read(&workspace).unwrap();
        assert_eq!(stored.agent_conversation_id.as_deref(), Some(root.as_str()));
        assert_eq!(stored.active_conversation_id.as_deref(), Some(new_id));
        drop(host);
        let restarted = NativeProjectHost::new(data.path(), "restart", Some(1)).unwrap();
        let stored = restarted.profiles().read(&workspace).unwrap();
        assert_eq!(stored.agent_conversation_id.as_deref(), Some(root.as_str()));
        assert_eq!(stored.active_conversation_id.as_deref(), Some(new_id));
    }

    #[test]
    fn historical_handoff_chain_resolves_to_the_live_tail_without_moving_matter_ownership() {
        use crate::runtime_binding::resolve_active_direct_conversation_id;
        use std::collections::HashMap;

        let (data, _workspace, host, profile) = bind();
        let root = profile.agent_conversation_id.clone().unwrap();
        let workspace = profile.workspace_id.clone();
        let at = now_iso();
        let binding = peer_protocol::runtime_harness::RuntimeBinding::default();
        for id in ["conv-2", "conv-3"] {
            host.conversations
                .create_direct_conversation(
                    &NewProjectConversation {
                        id: Some(id),
                        title: id,
                        workspace_id: &workspace,
                        workspace_path: None,
                        role: "project_agent",
                        mode: "project_agent",
                        parent_conversation_id: None,
                        created_at: &at,
                    },
                    &root,
                    &binding,
                    None,
                )
                .unwrap();
        }
        host.conversations
            .append_message_idempotent(
                &root,
                &json!({
                    "id": "root-reply", "role": "assistant", "kind": "agent_reply",
                    "content": "OLD ROOT", "createdAt": at,
                }),
                &at,
                None,
            )
            .unwrap();
        host.conversations
            .append_message_idempotent(
                "conv-3",
                &json!({
                    "id": "live-reply", "role": "assistant", "kind": "agent_reply",
                    "content": "LIVE TAIL", "createdAt": at,
                }),
                &at,
                None,
            )
            .unwrap();
        link_handoff(data.path(), &root, "conv-2");
        link_handoff(data.path(), "conv-2", "conv-3");

        let read = |id: &str| {
            host.conversations
                .read_metadata(id)
                .ok()
                .and_then(|snapshot| snapshot.metadata)
        };
        assert_eq!(
            resolve_active_direct_conversation_id(&profile, read).as_deref(),
            Some("conv-3")
        );
        let mut cyclic = HashMap::new();
        for id in [root.as_str(), "conv-2", "conv-3"] {
            cyclic.insert(id.to_owned(), read(id).unwrap());
        }
        cyclic.get_mut("conv-3").unwrap()["handoffDestinationId"] = json!("conv-2");
        assert_eq!(
            resolve_active_direct_conversation_id(&profile, |id| cyclic.get(id).cloned())
                .as_deref(),
            Some("conv-3"),
            "a handoff cycle stops on the last unvisited tail"
        );
        let mut long = HashMap::new();
        long.insert(root.clone(), read(&root).unwrap());
        long.get_mut(&root).unwrap()["handoffDestinationId"] = json!("hop-0");
        for hop in 0..40 {
            let id = format!("hop-{hop}");
            let mut meta = read("conv-3").unwrap();
            meta["id"] = json!(id);
            meta["handoffDestinationId"] = json!(format!("hop-{}", hop + 1));
            long.insert(id, meta);
        }
        let stopped = resolve_active_direct_conversation_id(&profile, |id| long.get(id).cloned());
        assert_eq!(stopped.as_deref(), Some("hop-31"));

        let directory = crate::BotDirectory::new(data.path());
        let listed = directory.list(&HashMap::new());
        let row = listed
            .iter()
            .find(|item| item.workspace_id == workspace)
            .unwrap();
        assert_eq!(
            row.profile.agent_conversation_id.as_deref(),
            Some(root.as_str())
        );
        assert_eq!(
            row.profile.active_conversation_id.as_deref(),
            Some("conv-3")
        );
        assert_eq!(row.preview, "LIVE TAIL");
        assert_eq!(row.state.unread, 1);
        let explicit = host
            .conversations
            .read_committed(&root, None, 1024 * 1024)
            .unwrap();
        assert!(
            explicit
                .history
                .messages
                .iter()
                .any(|row| row["content"] == "OLD ROOT")
        );

        let brief: crate::matter::Brief = serde_json::from_value(json!({
            "title": "Keep the root parent",
            "goal": "Matter ownership stays on the immutable root",
            "doneMeans": [{"id": "root", "text": "Parent remains the root conversation"}]
        }))
        .unwrap();
        let created = crate::matter::MatterService::new(data.path())
            .create_user(&workspace, "create-matter", brief)
            .unwrap();
        let matter = created.receipt["matterId"].as_str().unwrap();
        host.ensure_matter_thread(&workspace, matter).unwrap();
        let matter_meta = host
            .conversations
            .read_metadata(matter)
            .unwrap()
            .metadata
            .unwrap();
        assert_eq!(matter_meta["role"], "matter_thread");
        assert_eq!(matter_meta["parentConversationId"], root);
        let stored = host.profiles().read(&workspace).unwrap();
        assert_eq!(stored.agent_conversation_id.as_deref(), Some(root.as_str()));
        assert!(stored.active_conversation_id.is_none());
    }

    fn link_handoff(home: &std::path::Path, from: &str, to: &str) {
        let path = home.join("conversations/index.jsonl");
        let raw = fs::read_to_string(&path).unwrap();
        let mut lines = Vec::new();
        for line in raw.lines().filter(|line| !line.trim().is_empty()) {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["id"] == from {
                value["handoffDestinationId"] = json!(to);
            }
            lines.push(value.to_string());
        }
        fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    }
}
