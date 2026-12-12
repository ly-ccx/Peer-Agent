//! Core-owned routing and transfer of direct Bot conversations.
use super::*;
use crate::runtime_binding::{direct_conversation_owned, same_runtime_target};
use peer_protocol::{
    ConversationDispatchPhase,
    runtime_harness::{
        ContextHandoffPack, ConversationHandoffOrigin, LockedConversationRuntime, RuntimeBinding,
        RuntimeFrozenIdentity, RuntimeKind, resolve_image_input_support,
    },
};
use peer_runtime::{
    context_handoff::{admits_handoff_text, build_context_handoff},
    harness::{
        admit_direct_instance, admit_direct_instance_with_probe, cached_image_input_support,
    },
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
    /// Drop unread queued inputs when they are the only reason handoff cannot commit.
    #[serde(default)]
    pub discard_queued_inputs: bool,
}

enum RuntimeState {
    Empty,
    Locked(Box<LockedConversationRuntime>),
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
    identity: Option<(RuntimeFrozenIdentity, String)>,
    lock: Option<LockedConversationRuntime>,
}

impl HistoricalRuntime {
    fn observe(&mut self, row: &Value) {
        if is_user_conversation_input(row) {
            self.user_inputs += 1;
            if let Some(raw) = row.get("lockedRuntime")
                && let Ok(lock) = serde_json::from_value(raw.clone())
            {
                self.lock = Some(lock);
            }
        }
        if !row["directIntakeDigest"].is_string() && row["runtimeProtocol"]["phase"] != "dispatch" {
            return;
        }
        if let Some((identity, at)) = row.get("runtimeIdentity").and_then(|value| {
            let identity: RuntimeFrozenIdentity = serde_json::from_value(value.clone()).ok()?;
            Some((identity, row["createdAt"].as_str()?.to_owned()))
        }) {
            self.identity = Some((identity, at));
        }
    }
}

pub(super) fn adopt_locked_selection(
    store: &ConversationStore,
    home: &Path,
    workspace_path: &Path,
    conversation_id: &str,
    locked: &LockedConversationRuntime,
    preference: Option<&RuntimeBinding>,
) -> Result<DirectRuntimeSelection, ProjectError> {
    let locked = conversation_lock_for_turn(store, conversation_id, locked);
    let resolved =
        DirectRuntimeSelection::resolve_locked_turn(home, workspace_path, &locked, preference)?;
    if let Some(lock) = &resolved.refreshed
        && store
            .refresh_locked_runtime(conversation_id, lock)?
            .is_none()
    {
        return Err(ProjectError::code("NOT_FOUND"));
    }
    Ok(resolved.selection)
}

/// A queue row keeps the fingerprint it had when it was admitted. After an
/// earlier row refreshes the conversation lock, later rows of the same engine
/// must be checked against that current lock.
fn conversation_lock_for_turn(
    store: &ConversationStore,
    conversation_id: &str,
    queued: &LockedConversationRuntime,
) -> LockedConversationRuntime {
    let current = store
        .read_metadata(conversation_id)
        .ok()
        .and_then(|record| record.metadata)
        .and_then(|meta| {
            meta.get("lockedRuntime")
                .filter(|value| !value.is_null())
                .cloned()
        })
        .and_then(|value| serde_json::from_value::<LockedConversationRuntime>(value).ok());
    match current {
        Some(current)
            if current.instance_id == queued.instance_id
                && current.manifest_id == queued.manifest_id
                && current.kind == queued.kind =>
        {
            current
        }
        _ => queued.clone(),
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
        if let Some(lock) = meta.get("lockedRuntime").filter(|v| !v.is_null()) {
            return Ok(RuntimeState::Locked(
                serde_json::from_value(lock.clone())
                    .map_err(|_| ProjectError::code("CONVERSATION_RUNTIME_INVALID"))?,
            ));
        }
        if let Some(lock) = queued.iter().rev().find_map(|row| {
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
        if let Some(lock) = facts.lock {
            return Ok(RuntimeState::Locked(Box::new(lock)));
        }
        let Some((identity, at)) = facts.identity else {
            return Ok(RuntimeState::Empty);
        };
        let instance_id = match identity.runtime_instance_id.as_str() {
            "local:peer" => "peer-builtin",
            "local:codex" => "codex-default",
            "local:claude" => "claude-code-default",
            id => id,
        };
        let Some(manifest_id) = identity.manifest_id else {
            return Ok(RuntimeState::Empty);
        };
        let fingerprint = if identity.run_runtime_kind == RuntimeKind::Peer {
            crate::sha256_json(&json!(["peer-builtin"]))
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
            return Ok(RuntimeState::Empty);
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
            RuntimeState::Locked(lock) => {
                let projected = self.direct_workspace_path(workspace).and_then(|path| {
                    DirectRuntimeSelection::project_locked(&self.data_home, &path, &lock)
                });
                result["lockedRuntime"] = json!(lock);
                if meta["runtimeCandidate"].is_null()
                    && let Some(binding) = queued
                        .iter()
                        .rev()
                        .find(|row| row.thread_target == target)
                        .and_then(|row| row.runtime_override.as_ref())
                        .filter(|binding| same_runtime_target(&lock, binding))
                {
                    result["runtimeCandidate"] = json!(binding);
                }
                match projected {
                    Ok(crate::runtime_binding::LockProjection::Ready) => {
                        result["runtimeState"] = json!("locked");
                    }
                    Ok(crate::runtime_binding::LockProjection::Unavailable { detail }) => {
                        result["runtimeState"] = json!("unavailable");
                        result["runtimeDiagnostic"] = json!(detail);
                    }
                    Err(error) => {
                        result["runtimeState"] = json!("unavailable");
                        result["runtimeDiagnostic"] = json!(error.detail);
                    }
                }
            }
        }
        Ok(result)
    }

    /// Persist a user's in-place runtime switch for a direct conversation so
    /// sidebar badges, navigation, and restarts remember the chosen engine.
    pub fn set_direct_thread_runtime(
        &self,
        workspace: &str,
        conversation: Option<&str>,
        binding: &RuntimeBinding,
    ) -> Result<Value, ProjectError> {
        binding.validate().map_err(ProjectError::code)?;
        let (profile, id, meta) = self.direct_scope(workspace, conversation)?;
        let workspace_path = self.direct_workspace_path(workspace)?;
        let target = thread_target(&profile, &id);
        let queued = self.inputs.list(workspace)?;
        let state = self.thread_runtime(&id, &target, &meta, &queued)?;
        let selection = DirectRuntimeSelection::resolve_or_discovered(&self.data_home, binding)?;
        self.check_direct_target(&profile, &selection)?;
        let selection = selection.persist_discovered(&self.data_home)?;
        let exact = selection.exact_binding();
        if matches!(state, RuntimeState::Empty)
            && meta.get("lockedRuntime").is_none_or(Value::is_null)
        {
            self.conversations
                .set_conversation_runtime(&id, None, Some(&exact))?;
        } else {
            let next_lock = selection.conversation_lock(&workspace_path, now_iso());
            self.conversations
                .set_conversation_runtime(&id, Some(&next_lock), Some(&exact))?;
        }
        Ok(json!({
            "ok": true,
            "conversationId": id,
            "threadRuntime": self.direct_thread_projection(workspace, Some(&id))?,
        }))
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
                let (locked, selection) = match state {
                    RuntimeState::Locked(locked)
                        if requested.is_some_and(|req| !same_runtime_target(&locked, req)) =>
                    {
                        let requested = requested.expect("checked requested binding");
                        let selection = DirectRuntimeSelection::resolve_or_discovered(
                            &self.data_home,
                            requested,
                        )?;
                        self.check_direct_input(&profile, &selection, row, probe_external)?;
                        let selection = selection.persist_discovered(&self.data_home)?;
                        let next_lock =
                            selection.conversation_lock(&workspace_path, row.created_at.clone());
                        let exact = selection.exact_binding();
                        self.conversations.set_conversation_runtime(
                            &id,
                            Some(&next_lock),
                            Some(&exact),
                        )?;
                        (next_lock, selection)
                    }
                    RuntimeState::Locked(locked) => {
                        let preference = requested
                            .cloned()
                            .or_else(|| {
                                serde_json::from_value(meta["runtimeCandidate"].clone()).ok()
                            })
                            .or_else(|| {
                                queued
                                    .iter()
                                    .rev()
                                    .find(|row| row.thread_target == target)
                                    .and_then(|row| row.runtime_override.clone())
                            })
                            .filter(|preference| same_runtime_target(&locked, preference));
                        let selection = adopt_locked_selection(
                            &self.conversations,
                            &self.data_home,
                            &workspace_path,
                            &id,
                            &locked,
                            preference.as_ref(),
                        )?;
                        self.check_direct_input(
                            &profile,
                            &selection,
                            row,
                            probe_external && requested.is_some(),
                        )?;
                        let row_lock =
                            selection.conversation_lock(&workspace_path, locked.locked_at.clone());
                        let row_lock = LockedConversationRuntime {
                            handoff_origin: locked.handoff_origin.clone(),
                            ..row_lock
                        };
                        if requested.is_some()
                            || meta.get("lockedRuntime").is_none_or(Value::is_null)
                        {
                            self.conversations.set_conversation_runtime(
                                &id,
                                Some(&row_lock),
                                Some(&selection.exact_binding()),
                            )?;
                        }
                        (row_lock, selection)
                    }
                    RuntimeState::Empty => {
                        let candidate: Option<RuntimeBinding> =
                            serde_json::from_value(meta["runtimeCandidate"].clone()).ok();
                        let explicit = requested.or(candidate.as_ref());
                        let mut selection = self.new_direct_runtime(
                            &profile,
                            explicit,
                            self.row_allows_default_external(&profile, row),
                        )?;
                        if explicit.is_none()
                            && profile.runtime_binding.is_none()
                            && selection.instance.kind() != RuntimeKind::Peer
                            && row.attachments.as_ref().is_some_and(|items| {
                                items.iter().any(|item| item["kind"] == "image")
                            })
                            && cached_image_input_support(&selection.instance) == Some(false)
                        {
                            selection = self.new_direct_runtime(&profile, None, false)?;
                        }
                        self.check_direct_input(&profile, &selection, row, probe_external)?;
                        let selection = selection.persist_discovered(&self.data_home)?;
                        let next_lock =
                            selection.conversation_lock(&workspace_path, row.created_at.clone());
                        self.conversations.set_conversation_runtime(
                            &id,
                            Some(&next_lock),
                            Some(&selection.exact_binding()),
                        )?;
                        (next_lock, selection)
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
        if let Some(binding) = requested {
            return DirectRuntimeSelection::resolve_or_discovered(&self.data_home, binding);
        }
        if allow_external {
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
        DirectRuntimeSelection::resolve(&self.data_home, None, None, allow_external)
            .map_err(|error| ProjectError::code(error.code))
    }

    fn row_allows_default_external(&self, profile: &BotProfile, row: &ProjectInput) -> bool {
        if row.attachments.as_ref().is_none_or(Vec::is_empty) && row.attachment_refs.is_empty() {
            return true;
        }
        crate::attachments::validate_external_input_attachments(
            RuntimeKind::Acp,
            &self.data_home,
            &profile.workspace_id,
            row.attachments.as_deref(),
            &row.attachment_refs,
        )
        .is_ok()
    }

    fn check_direct_input(
        &self,
        profile: &BotProfile,
        selection: &DirectRuntimeSelection,
        row: &ProjectInput,
        probe_external: bool,
    ) -> Result<(), ProjectError> {
        self.check_direct_target(profile, selection)?;
        let kind = selection.instance.kind();
        if kind == RuntimeKind::Peer {
            return Ok(());
        }
        let prepared = crate::attachments::validate_external_input_attachments(
            kind,
            &self.data_home,
            &profile.workspace_id,
            row.attachments.as_deref(),
            &row.attachment_refs,
        )?;
        let has_images = !prepared.images.is_empty();
        if probe_external {
            let probe = self
                .admit_external_target_with_probe(profile, selection)
                .map_err(|error| {
                    ProjectError::new("CONVERSATION_RUNTIME_REJECTED", error.detail)
                })?;
            if has_images
                && resolve_image_input_support(
                    kind,
                    probe.observed.capabilities.as_ref(),
                    &probe.routing_models,
                ) == Some(false)
            {
                return Err(ProjectError::code("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED"));
            }
        } else if has_images && cached_image_input_support(&selection.instance) == Some(false) {
            return Err(ProjectError::code("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED"));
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

    fn admit_external_target_with_probe(
        &self,
        profile: &BotProfile,
        runtime: &DirectRuntimeSelection,
    ) -> Result<peer_protocol::runtime_manifest::RuntimeInstanceProbeResult, ProjectError> {
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| ProjectError::code("runtime_admission_unavailable"))?;
        let probe = executor
            .block_on(admit_direct_instance_with_probe(
                &runtime.instance,
                &runtime.binding,
            ))
            .map_err(|denied| ProjectError::new("HANDOFF_TARGET_UNAVAILABLE", denied.code))?;
        if runtime.instance.kind() != RuntimeKind::Peer {
            let access = crate::verifier::delegated_access(&self.data_home, &profile.workspace_id)?;
            access
                .snapshot()
                .map_err(|error| ProjectError::code(error.0))?;
        }
        Ok(probe)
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
pub(crate) struct HandoffFacts {
    pub(crate) goal: String,
    pub(crate) decisions: Vec<String>,
    pub(crate) recent: std::collections::VecDeque<String>,
    pub(crate) questions: Vec<String>,
    pub(crate) files: Vec<String>,
    omitted: bool,
    unsettled: HashMap<String, bool>,
    failed_inputs: HashSet<String>,
}

// Project public prose before applying the stricter handoff admission rules.
// Never infer a goal from assistant narration when a user message is withheld.
fn handoff_prose(raw: &str) -> String {
    static INTERNAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<(?:think|thinking|analysis|reasoning|permission_?grant|approval)\b[^>]*>.*?(?:</(?:think|thinking|analysis|reasoning|permission_?grant|approval)>|\z)").expect("internal blocks")
    });
    let text = peer_store::memory_markdown::redact_credential_text(
        &INTERNAL.replace_all(raw, "[omitted]"),
    );
    if admits_handoff_text(&text) {
        text
    } else {
        "[sensitive context omitted]".into()
    }
}

impl HandoffFacts {
    pub(crate) fn observe(&mut self, row: &Value) {
        self.note_terminal_failure(row);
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
        let raw_text = row["content"].as_str().unwrap_or("");
        // Only authored public message bodies and sanitized attachment metadata enter
        // the handoff. Never copy base64 data URLs, blob digests, filesystem paths,
        // raw tool results, session IDs or approval metadata.
        let owned_text: String;
        let text: &str = if is_user_conversation_input(row) && row["kind"] == "user_input" {
            let attachment_summary = row["attachments"]
                .as_array()
                .and_then(|atts| crate::attachments::summarize_attachments_for_handoff(atts));
            let combined = match (raw_text.trim().is_empty(), attachment_summary) {
                (false, Some(summary)) => format!("{raw_text} {summary}"),
                (true, Some(summary)) => summary,
                (false, None) => raw_text.to_owned(),
                (true, None) => return,
            };
            owned_text = handoff_prose(&combined);
            self.goal = owned_text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or(&owned_text)
                .to_owned();
            self.push_recent("User", &owned_text);
            &owned_text
        } else if row["role"] == "assistant" && row["kind"] == "agent_reply" {
            owned_text = handoff_prose(raw_text);
            self.push_recent("Assistant", &owned_text);
            &owned_text
        } else {
            return;
        };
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

    fn note_terminal_failure(&mut self, row: &Value) {
        let card = row["kind"] == "system_card"
            && (row["card"] == "agent_unavailable"
                || row["cards"].as_array().is_some_and(|cards| {
                    cards.iter().any(|card| card["kind"] == "agent_unavailable")
                }));
        let errored = row["kind"] == "agent_turn"
            && matches!(
                row["meta"]["diagnosticTiming"]["outcome"].as_str(),
                Some("error" | "failed")
            );
        if !card && !errored {
            return;
        }
        for key in ["replyTo", "userInputs"] {
            let Some(anchors) = row[key].as_array() else {
                continue;
            };
            for anchor in anchors {
                let Some(value) = anchor.as_str() else {
                    continue;
                };
                let bare = value.strip_prefix("input-").unwrap_or(value);
                if !bare.is_empty() {
                    self.failed_inputs.insert(bare.to_owned());
                }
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
    settle_ids: Vec<String>,
    abandon_unread: bool,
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

pub(crate) fn handoff_file_revisions(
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
        access: &crate::input_queue::ThreadQueueAccess<'_>,
        active: bool,
        discard_queued_inputs: bool,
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
        let target = thread_target(profile, id);
        let mut settle_ids = Vec::new();
        let mut queued_input = false;
        for (consumed, row) in access.pending_for(&target) {
            if consumed && facts.failed_inputs.contains(&row.input_id) {
                settle_ids.push(row.input_id.clone());
            } else {
                queued_input = true;
            }
        }
        if queued_input {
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
        let abandon_unread = discard_queued_inputs && blockers == ["queued_input"];
        if abandon_unread {
            blockers.clear();
            // Unread rows are abandoned. A consumed row that never reached a
            // failure card still sits in the execution window and must be
            // marked finished in the same settlement.
            for (consumed, row) in access.pending_for(&target) {
                if consumed && !settle_ids.iter().any(|id| id == &row.input_id) {
                    settle_ids.push(row.input_id.clone());
                }
            }
        }

        let (source_instance_id, source_kind) =
            match self.thread_runtime(id, &target, meta, access.inputs())? {
                RuntimeState::Locked(lock) => (lock.instance_id, Some(lock.kind)),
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
            settle_ids,
            abandon_unread,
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
            .with_thread_snapshot(workspace, &thread, |access| {
                self.inspect_handoff(
                    &profile,
                    &id,
                    &meta,
                    access,
                    self.conversation_busy(&id),
                    false,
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
            request.discard_queued_inputs,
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
            .with_thread_snapshot(workspace, &thread, |access| {
                let (_, _, meta) = self.direct_scope(workspace, Some(&id))?;
                let source = self.inspect_handoff(
                    &profile,
                    &id,
                    &meta,
                    access,
                    self.conversation_busy(&id),
                    request.discard_queued_inputs,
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
        let committed = self
            .inputs
            .with_thread_snapshot(workspace, &thread, |access| {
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
                    access,
                    admission.is_none(),
                    request.discard_queued_inputs,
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
                    .map_err(|error| ProjectError::new("HANDOFF_TARGET_CHANGED", error.code))??;
                access.settle(&thread, &source.settle_ids, source.abandon_unread)?;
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
    #[cfg(unix)]
    use peer_protocol::runtime_manifest::RuntimeInstanceMutationInput;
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

    #[cfg(unix)]
    fn install_codex_fixture(data: &Path, directory: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let binary = directory.join("codex-fixture");
        fs::write(
            &binary,
            include_bytes!("../../../peer-core-rpc/tests/fixtures/codex-direct.py"),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        install(data, Some(&binary));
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
    fn matter_wake_and_input_inherit_the_active_thread_runtime() {
        let (data, _workspace, host, profile) = bind();
        let scope = &profile.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let mut codex = install(data.path(), None);
        codex.model = Some("gpt-5.5".into());
        codex.effort = Some("high".into());
        host.set_direct_thread_runtime(scope, Some(main), &codex)
            .unwrap();
        let item = MatterService::new(data.path())
            .create_user(
                scope,
                "prepare-matter",
                serde_json::from_value(json!({
                    "title": "External wake",
                    "goal": "Keep the selected model in the scoped Matter thread",
                    "doneMeans": "Wake and follow-up share a runtime",
                }))
                .unwrap(),
            )
            .unwrap();
        let matter = item.receipt["matterId"].as_str().unwrap();
        host.ensure_matter_thread(scope, matter).unwrap();
        let metadata = host
            .conversations
            .read_metadata(matter)
            .unwrap()
            .metadata
            .unwrap();
        assert!(crate::runtime_binding::external_conversation_owned(
            &profile, matter, &metadata
        ));
        let mut foreign = metadata;
        foreign["parentConversationId"] = json!("another-bot");
        assert!(!crate::runtime_binding::external_conversation_owned(
            &profile, matter, &foreign
        ));
        let selected = host
            .resolve_conversation_runtime_selection(scope, matter)
            .unwrap();
        assert_eq!(selected.binding, codex);
        let queued = host
            .submit_matter_input(&input(scope, "matter-follow", "Follow up"), matter)
            .unwrap();
        assert_eq!(queued.runtime_override, Some(codex));
    }

    #[test]
    fn two_hosts_can_switch_the_same_thread_in_place_without_locking_out_other_engines() {
        let (data, _directory, host, profile) = bind();
        let second = NativeProjectHost::new(data.path(), "test", Some(1)).unwrap();
        let codex = install(data.path(), None);
        let peer = RuntimeBinding::default();
        let id = &profile.workspace_id;
        let first = host
            .submit_user_input_with_runtime(&input(id, "first", "one"), Some(&peer))
            .unwrap();
        assert_eq!(
            first.locked_runtime.as_ref().unwrap().kind,
            RuntimeKind::Peer
        );
        let switched = second
            .submit_user_input_with_runtime(&input(id, "switched", "two"), Some(&codex))
            .unwrap();
        let latest_lock = switched.locked_runtime.clone().unwrap();
        assert_eq!(latest_lock.kind, RuntimeKind::Codex);
        assert_eq!(host.inputs.list(id).unwrap().len(), 2);
        // Changing global default does not overwrite the conversation's remembered active runtime.
        let store = RuntimeInstanceStore::new(data.path());
        store
            .set_default("peer-builtin", store.list().unwrap().revision)
            .unwrap();
        let resumed = host
            .submit_user_input_full(&input(id, "next", "continue"))
            .unwrap();
        assert_eq!(resumed.locked_runtime.unwrap(), latest_lock);
        // Idempotent retry of the same inputId succeeds; conflicting runtime on the same inputId is rejected.
        let retried = second
            .submit_user_input_full(&input(id, &first.input_id, &first.text))
            .unwrap();
        assert_eq!(retried.input_id, first.input_id);
        let conflict = second
            .submit_user_input_with_runtime(&input(id, &first.input_id, &first.text), Some(&codex))
            .unwrap_err();
        assert_eq!(conflict.code, "input_runtime_conflict");
        assert_eq!(host.inputs.list(id).unwrap().len(), 3);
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
    fn old_intakes_are_derived_without_rewriting_and_mixed_history_remains_switchable() {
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
        assert_ne!(view["runtimeState"], "legacy_mixed_readonly");
        let switched = host
            .submit_user_input_with_runtime(
                &input(&profile.workspace_id, "unsealed", "continue seamlessly"),
                Some(&RuntimeBinding::default()),
            )
            .unwrap();
        assert_eq!(switched.locked_runtime.unwrap().kind, RuntimeKind::Peer);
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
            discard_queued_inputs: false,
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
            discard_queued_inputs: false,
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
        // Historical handed-off source threads are no longer sealed read-only.
        let unsealed = host
            .submit_user_input_full(&input(workspace, "reopened", "continue on source"))
            .unwrap();
        assert_eq!(unsealed.locked_runtime.unwrap().kind, RuntimeKind::Peer);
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
            discard_queued_inputs: false,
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
            discard_queued_inputs: false,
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

    #[cfg(unix)]
    fn fingerprint(home: &Path) -> String {
        DirectRuntimeSelection::explicit(home, "codex-default", None, None)
            .unwrap()
            .account_fingerprint(Path::new("/"))
    }

    #[cfg(unix)]
    fn failure_card(input_id: &str) -> Value {
        json!({
            "id": format!("card-{input_id}"),
            "role": "assistant",
            "kind": "system_card",
            "card": "agent_unavailable",
            "replyTo": [format!("input-{input_id}")],
            "content": "代理暂时无法处理这条消息，请重试。",
            "meta": {"errorCode": "CONVERSATION_RUNTIME_UNAVAILABLE"},
            "createdAt": now_iso(),
        })
    }

    #[test]
    fn handoff_request_defaults_discard_and_accepts_camel_case() {
        let missing: ConversationHandoffRequest = serde_json::from_value(json!({
            "workspaceId": "ws",
            "sourceConversationId": "conversation",
            "targetInstanceId": "peer-builtin",
        }))
        .unwrap();
        assert!(!missing.discard_queued_inputs);
        let enabled: ConversationHandoffRequest = serde_json::from_value(json!({
            "workspaceId": "ws",
            "sourceConversationId": "conversation",
            "targetInstanceId": "peer-builtin",
            "discardQueuedInputs": true,
        }))
        .unwrap();
        assert!(enabled.discard_queued_inputs);
        assert!(
            serde_json::from_value::<ConversationHandoffRequest>(json!({
                "workspaceId": "ws",
                "sourceConversationId": "conversation",
                "targetInstanceId": "peer-builtin",
                "unknown": true,
            }))
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn zero_external_session_adopts_a_replaced_binary_and_refreshes_the_lock() {
        use std::os::unix::fs::PermissionsExt;
        let (data, directory, host, profile) = bind();
        let first_binary = directory.path().join("engine-a");
        let second_binary = directory.path().join("engine-b");
        for path in [&first_binary, &second_binary] {
            fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let binding = install(data.path(), Some(&first_binary));
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        let locked = host
            .submit_user_input_with_runtime(
                &input(&workspace, "opened", "Start without an external session."),
                Some(&binding),
            )
            .unwrap();
        let original = locked.locked_runtime.unwrap().account_scope_fingerprint;
        assert_eq!(original, fingerprint(data.path()));
        let store = RuntimeInstanceStore::new(data.path());
        let snapshot = store.list().unwrap();
        let mut settings = snapshot
            .instances
            .iter()
            .find(|row| row.settings.instance_id == "codex-default")
            .unwrap()
            .settings
            .clone();
        settings.binary_path = Some(second_binary.to_string_lossy().into_owned());
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(snapshot.revision),
                instance: settings,
            })
            .unwrap();
        let index = fs::read(data.path().join("conversations/index.jsonl")).unwrap();
        let projected = host
            .direct_thread_projection(&workspace, Some(&conversation))
            .unwrap();
        assert_eq!(projected["runtimeState"], "locked");
        assert!(projected.get("runtimeDiagnostic").is_none());
        assert_eq!(
            fs::read(data.path().join("conversations/index.jsonl")).unwrap(),
            index
        );
        let resumed = host
            .submit_user_input_with_runtime(
                &input(&workspace, "resumed", "Continue on the new binary."),
                Some(&binding),
            )
            .unwrap();
        let refreshed = resumed.locked_runtime.unwrap();
        assert_eq!(refreshed.instance_id, "codex-default");
        assert_eq!(refreshed.manifest_id, "codex");
        assert_eq!(refreshed.kind, RuntimeKind::Codex);
        assert_eq!(
            refreshed.account_scope_fingerprint,
            fingerprint(data.path())
        );
        assert_ne!(refreshed.account_scope_fingerprint, original);
        let meta = host
            .conversations
            .read_metadata(&conversation)
            .unwrap()
            .metadata
            .unwrap();
        assert_eq!(
            meta["lockedRuntime"]["accountScopeFingerprint"],
            refreshed.account_scope_fingerprint
        );
        host.inputs
            .consume(&workspace, &conversation, &host.conversations, true)
            .unwrap();
        assert!(
            host.inputs
                .requeue_for_retry(&workspace, "opened", true, Some("retry-opened"))
                .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn zero_external_session_persists_a_discovered_preset_with_the_same_identity() {
        use std::os::unix::fs::PermissionsExt;
        // Discovery reads the process PATH, and this crate forbids unsafe env mutation.
        // Re-exec this one test with a temporary executable prepended to PATH.
        if std::env::var_os("PEER_ITEM_319_DISCOVERY").is_none() {
            let bin = tempfile::tempdir().unwrap();
            let program = bin.path().join("codex");
            fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            let mut path = std::ffi::OsString::from(bin.path());
            path.push(":");
            if let Some(existing) = std::env::var_os("PATH") {
                path.push(&existing);
            }
            let output =
                std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .env("PEER_ITEM_319_DISCOVERY", "1")
                    .env("PATH", path)
                    .args([
                        "--test-threads=1",
                        "zero_external_session_persists_a_discovered_preset_with_the_same_identity",
                    ])
                    .output()
                    .expect("re-exec discovery test");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "discovery child failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            return;
        }
        let (data, _directory, host, profile) = bind();
        let binding = install(data.path(), None);
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        host.submit_user_input_with_runtime(
            &input(
                &workspace,
                "preset",
                "Lock before the saved row disappears.",
            ),
            Some(&binding),
        )
        .unwrap();
        let store = RuntimeInstanceStore::new(data.path());
        let revision = store.list().unwrap().revision;
        store
            .delete(RuntimeInstanceMutationInput {
                instance_id: "codex-default".into(),
                expected_revision: Some(revision),
            })
            .unwrap();
        let projected = host
            .direct_thread_projection(&workspace, Some(&conversation))
            .unwrap();
        assert_eq!(projected["runtimeState"], "locked", "{projected}");
        assert!(
            !store
                .list()
                .unwrap()
                .instances
                .iter()
                .any(|row| row.settings.instance_id == "codex-default")
        );
        host.submit_user_input_with_runtime(
            &input(&workspace, "adopted", "Persist the discovered preset."),
            Some(&binding),
        )
        .unwrap();
        let saved = store.list().unwrap();
        assert!(
            saved
                .instances
                .iter()
                .any(|row| row.settings.instance_id == "codex-default"
                    && row.settings.manifest_id == "codex"
                    && row.settings.enabled)
        );
        let meta = host
            .conversations
            .read_metadata(&conversation)
            .unwrap()
            .metadata
            .unwrap();
        assert_eq!(meta["lockedRuntime"]["instanceId"], "codex-default");
        assert_eq!(meta["lockedRuntime"]["manifestId"], "codex");
    }

    #[cfg(unix)]
    #[test]
    fn changed_fingerprint_adopts_seamlessly_and_removed_instance_stays_switchable() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (data, directory, host, profile) = bind();
        let first_binary = directory.path().join("engine-a");
        let second_binary = directory.path().join("engine-b");
        for path in [&first_binary, &second_binary] {
            fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let binding = install(data.path(), Some(&first_binary));
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        let first_turn = host
            .submit_user_input_with_runtime(
                &input(
                    &workspace,
                    "session",
                    "This turn reached an external session.",
                ),
                Some(&binding),
            )
            .unwrap();
        let first_fp = first_turn
            .locked_runtime
            .as_ref()
            .unwrap()
            .account_scope_fingerprint
            .clone();
        let at = now_iso();
        host.conversations
            .append_message_idempotent(
                &conversation,
                &json!({
                    "id": "external-reply",
                    "kind": "agent_reply",
                    "role": "assistant",
                    "content": "The external session is open.",
                    "replyTo": ["input-session"],
                    "runtimeProtocol": {"phase": "dispatch", "sessionId": "external-session"},
                    "createdAt": at,
                }),
                &at,
                None,
            )
            .unwrap();
        let store = RuntimeInstanceStore::new(data.path());
        let snapshot = store.list().unwrap();
        let mut settings = snapshot
            .instances
            .iter()
            .find(|row| row.settings.instance_id == "codex-default")
            .unwrap()
            .settings
            .clone();
        settings.binary_path = Some(second_binary.to_string_lossy().into_owned());
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(snapshot.revision),
                instance: settings,
            })
            .unwrap();
        // Changed binary path adopts the refreshed fingerprint seamlessly instead of locking the thread.
        let projected = host
            .direct_thread_projection(&workspace, Some(&conversation))
            .unwrap();
        assert_eq!(projected["runtimeState"], "locked");
        let refreshed = host
            .submit_user_input_with_runtime(
                &input(&workspace, "again", "Continue on refreshed binary."),
                Some(&binding),
            )
            .unwrap();
        assert_ne!(
            refreshed.locked_runtime.unwrap().account_scope_fingerprint,
            first_fp
        );
        // Disabling the remembered instance reports unavailable for that instance,
        // while still allowing an immediate in-place switch to another ready engine.
        let snapshot = store.list().unwrap();
        let mut disabled = snapshot
            .instances
            .iter()
            .find(|row| row.settings.instance_id == "codex-default")
            .unwrap()
            .settings
            .clone();
        disabled.enabled = false;
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(snapshot.revision),
                instance: disabled,
            })
            .unwrap();
        runtime.block_on(async {
            host.ensure_lease(&workspace).unwrap();
            host.recover_workspace_barrier(&workspace, &CancellationToken::new())
                .await
                .unwrap();
        });
        let after_disable = host
            .direct_thread_projection(&workspace, Some(&conversation))
            .unwrap();
        assert_eq!(after_disable["runtimeState"], "unavailable");
        assert_eq!(
            after_disable["runtimeDiagnostic"],
            "RUNTIME_INSTANCE_DISABLED"
        );
        let escaped = host
            .submit_user_input_with_runtime(
                &input(&workspace, "escape", "Switch to Peer Core after disable."),
                Some(&RuntimeBinding::default()),
            )
            .unwrap();
        assert_eq!(escaped.locked_runtime.unwrap().kind, RuntimeKind::Peer);
        let recovered = host
            .direct_thread_projection(&workspace, Some(&conversation))
            .unwrap();
        assert_eq!(recovered["runtimeState"], "locked");
        assert_eq!(recovered["lockedRuntime"]["instanceId"], "peer-builtin");
    }

    #[cfg(unix)]
    #[test]
    fn a_consumed_failure_does_not_block_handoff_and_retry_still_requeues() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let (data, directory, host, profile) = bind();
        install_codex_fixture(data.path(), directory.path());
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        host.submit_user_input_with_runtime(
            &input(
                &workspace,
                "stuck",
                "Decision: Keep going after the failure.",
            ),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        host.inputs
            .consume(&workspace, &conversation, &host.conversations, true)
            .unwrap();
        let at = now_iso();
        host.conversations
            .append_message_idempotent(&conversation, &failure_card("stuck"), &at, None)
            .unwrap();
        let before = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert_eq!(before.cursor.as_deref(), Some("stuck"));
        assert_ne!(before.executed_cursor.as_deref(), Some("stuck"));
        assert!(before.execution_depth >= 1);
        let request = ConversationHandoffRequest {
            workspace_id: workspace.clone(),
            source_conversation_id: conversation.clone(),
            target_instance_id: "codex-default".into(),
            target_model: None,
            target_effort: None,
            source_revision: None,
            target_revision: None,
            operation_id: None,
            discard_queued_inputs: false,
        };
        let preview = host.preview_conversation_handoff(&request).unwrap();
        assert_eq!(preview["settled"], true, "{preview}");
        assert_eq!(preview["blockers"], json!([]), "{preview}");
        assert!(
            host.inputs
                .requeue_for_retry(&workspace, "stuck", true, Some("retry-stuck"))
                .unwrap()
        );
        let still = host.preview_conversation_handoff(&request).unwrap();
        assert_eq!(still["blockers"], json!([]), "{still}");
        let committed = host
            .commit_conversation_handoff(&ConversationHandoffRequest {
                source_revision: still["sourceRevision"].as_str().map(str::to_owned),
                target_revision: still["targetAdmission"]["revision"].as_u64(),
                operation_id: Some("settle-stuck".into()),
                ..request
            })
            .unwrap();
        assert_eq!(committed["ok"], true, "{committed}");
        let after = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert_eq!(after.execution_depth, 0, "{after:?}");
        assert!(
            host.inputs
                .requeue_for_retry(&workspace, "stuck", true, Some("retry-after-settle"))
                .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn discard_queued_inputs_commits_only_when_that_is_the_only_blocker() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let (data, directory, host, profile) = bind();
        install_codex_fixture(data.path(), directory.path());
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        host.submit_user_input_with_runtime(
            &input(&workspace, "history", "Decision: Keep the existing scope."),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        host.inputs
            .consume(&workspace, &conversation, &host.conversations, true)
            .unwrap();
        host.inputs
            .mark_executed(&workspace, &["history".into()], &[], true)
            .unwrap();
        host.submit_user_input_with_runtime(
            &input(&workspace, "queued", "This input is still waiting."),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        let mut request = ConversationHandoffRequest {
            workspace_id: workspace.clone(),
            source_conversation_id: conversation.clone(),
            target_instance_id: "codex-default".into(),
            target_model: None,
            target_effort: None,
            source_revision: None,
            target_revision: None,
            operation_id: Some("drop-queue".into()),
            discard_queued_inputs: false,
        };
        let blocked = host.preview_conversation_handoff(&request).unwrap();
        assert_eq!(blocked["blockers"], json!(["queued_input"]), "{blocked}");
        request.source_revision = blocked["sourceRevision"].as_str().map(str::to_owned);
        request.target_revision = blocked["targetAdmission"]["revision"].as_u64();
        let refused = host.commit_conversation_handoff(&request).unwrap_err();
        assert_eq!(refused.code, "HANDOFF_SOURCE_NOT_SETTLED");
        assert_eq!(refused.detail, "queued_input");
        host.active_conversations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(conversation.clone(), "turn-live".into());
        request.discard_queued_inputs = true;
        let busy = host.commit_conversation_handoff(&request).unwrap_err();
        assert_eq!(busy.code, "HANDOFF_SOURCE_NOT_SETTLED");
        assert!(busy.detail.contains("active_run"), "{busy:?}");
        host.active_conversations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&conversation);
        let at = now_iso();
        let opened = host
            .approvals
            .open(
                &peer_store::HostApproval {
                    approval_id: "approval-queued",
                    workspace_id: Some(&workspace),
                    conversation_id: &conversation,
                    stream_id: "stream-queued",
                    plan_id: None,
                    session_id: None,
                    capability_id: "local.shell.exec",
                    args_digest: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    policy_revision: "1",
                    created_at: &at,
                    deadline_at: None,
                },
                None,
            )
            .unwrap();
        let waiting = host.commit_conversation_handoff(&request).unwrap_err();
        assert_eq!(waiting.code, "HANDOFF_SOURCE_NOT_SETTLED");
        assert!(waiting.detail.contains("pending_approval"), "{waiting:?}");
        assert!(!waiting.detail.contains("active_run"));
        host.approvals
            .decide(
                &opened,
                peer_store::ApprovalState::Denied,
                peer_store::ApprovalDecision::LocalUser,
                &at,
                None,
                None,
            )
            .unwrap();
        let committed = host.commit_conversation_handoff(&request).unwrap();
        assert_eq!(committed["ok"], true, "{committed}");
        let after = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert_eq!(after.depth, 0, "{after:?}");
        assert_eq!(
            host.preview_conversation_handoff(&request).unwrap()["blockers"],
            json!(["already_handed_off"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_handoff_keeps_queued_inputs_when_discard_was_requested() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let (data, directory, host, profile) = bind();
        install_codex_fixture(data.path(), directory.path());
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        // No admitted goal, so commit passes the queue fence and then fails
        // before the destination exists. Settlement used to run in that gap.
        host.submit_user_input_with_runtime(
            &input(&workspace, "queued", "This input is still waiting."),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        let preview = host
            .preview_conversation_handoff(&ConversationHandoffRequest {
                workspace_id: workspace.clone(),
                source_conversation_id: conversation.clone(),
                target_instance_id: "codex-default".into(),
                target_model: None,
                target_effort: None,
                source_revision: None,
                target_revision: None,
                operation_id: Some("missing-goal".into()),
                discard_queued_inputs: true,
            })
            .unwrap();
        assert_eq!(preview["blockers"], json!(["queued_input"]), "{preview}");
        let before = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert!(before.depth >= 1, "{before:?}");
        let failed = host
            .commit_conversation_handoff(&ConversationHandoffRequest {
                workspace_id: workspace.clone(),
                source_conversation_id: conversation,
                target_instance_id: "codex-default".into(),
                target_model: None,
                target_effort: None,
                source_revision: preview["sourceRevision"].as_str().map(str::to_owned),
                target_revision: preview["targetAdmission"]["revision"].as_u64(),
                operation_id: Some("missing-goal".into()),
                discard_queued_inputs: true,
            })
            .unwrap_err();
        assert_eq!(failed.code, "HANDOFF_GOAL_UNAVAILABLE", "{failed:?}");
        let after = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert_eq!(after.depth, before.depth, "{after:?}");
        assert_eq!(after.execution_depth, before.execution_depth, "{after:?}");
        assert_eq!(after.cursor, before.cursor, "{after:?}");
    }

    #[cfg(unix)]
    #[test]
    fn discard_clears_a_consumed_input_that_has_no_failure_card() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let (data, directory, host, profile) = bind();
        install_codex_fixture(data.path(), directory.path());
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        host.submit_user_input_with_runtime(
            &input(
                &workspace,
                "held",
                "Decision: This turn was consumed without a failure card.",
            ),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        host.inputs
            .consume(&workspace, &conversation, &host.conversations, true)
            .unwrap();
        host.submit_user_input_with_runtime(
            &input(&workspace, "waiting", "This input has not been sent."),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
        let before = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert!(before.execution_depth >= 1, "{before:?}");
        assert!(before.depth >= 1, "{before:?}");
        let preview = host
            .preview_conversation_handoff(&ConversationHandoffRequest {
                workspace_id: workspace.clone(),
                source_conversation_id: conversation.clone(),
                target_instance_id: "codex-default".into(),
                target_model: None,
                target_effort: None,
                source_revision: None,
                target_revision: None,
                operation_id: None,
                discard_queued_inputs: true,
            })
            .unwrap();
        assert_eq!(preview["blockers"], json!(["queued_input"]), "{preview}");
        let committed = host
            .commit_conversation_handoff(&ConversationHandoffRequest {
                workspace_id: workspace.clone(),
                source_conversation_id: conversation,
                target_instance_id: "codex-default".into(),
                target_model: None,
                target_effort: None,
                source_revision: preview["sourceRevision"].as_str().map(str::to_owned),
                target_revision: preview["targetAdmission"]["revision"].as_u64(),
                operation_id: Some("clear-held".into()),
                discard_queued_inputs: true,
            })
            .unwrap();
        assert_eq!(committed["ok"], true, "{committed}");
        let after = host.inputs.diagnostic_snapshot(&workspace).unwrap();
        assert_eq!(after.depth, 0, "{after:?}");
        assert_eq!(after.execution_depth, 0, "{after:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_refreshed_lock_covers_an_older_queued_row_after_an_external_session() {
        use std::os::unix::fs::PermissionsExt;
        let (data, directory, host, profile) = bind();
        let first_binary = directory.path().join("engine-a");
        let second_binary = directory.path().join("engine-b");
        for path in [&first_binary, &second_binary] {
            fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let binding = install(data.path(), Some(&first_binary));
        let workspace = profile.workspace_id.clone();
        let conversation = profile.agent_conversation_id.clone().unwrap();
        let first = host
            .submit_user_input_with_runtime(
                &input(&workspace, "first", "Queue the old fingerprint."),
                Some(&binding),
            )
            .unwrap();
        let second = host
            .submit_user_input_with_runtime(
                &input(
                    &workspace,
                    "second",
                    "Keep the old fingerprint on this row.",
                ),
                Some(&binding),
            )
            .unwrap();
        let stale = second.locked_runtime.clone().unwrap();
        assert_eq!(stale.account_scope_fingerprint, fingerprint(data.path()));
        let store = RuntimeInstanceStore::new(data.path());
        let snapshot = store.list().unwrap();
        let mut settings = snapshot
            .instances
            .iter()
            .find(|row| row.settings.instance_id == "codex-default")
            .unwrap()
            .settings
            .clone();
        settings.binary_path = Some(second_binary.to_string_lossy().into_owned());
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(snapshot.revision),
                instance: settings,
            })
            .unwrap();
        let path = host.direct_workspace_path(&workspace).unwrap();
        adopt_locked_selection(
            &host.conversations,
            data.path(),
            &path,
            &conversation,
            first.locked_runtime.as_ref().unwrap(),
            Some(&binding),
        )
        .unwrap();
        let at = now_iso();
        host.conversations
            .append_message_idempotent(
                &conversation,
                &json!({
                    "id": "external-reply",
                    "kind": "agent_reply",
                    "role": "assistant",
                    "content": "The external session is open.",
                    "replyTo": ["input-first"],
                    "runtimeProtocol": {"sessionId": "external-session"},
                    "createdAt": at,
                }),
                &at,
                None,
            )
            .unwrap();
        let resumed = adopt_locked_selection(
            &host.conversations,
            data.path(),
            &path,
            &conversation,
            &stale,
            Some(&binding),
        )
        .unwrap();
        assert_eq!(
            resumed.account_fingerprint(Path::new("/")),
            fingerprint(data.path())
        );
        assert_ne!(
            resumed.account_fingerprint(Path::new("/")),
            stale.account_scope_fingerprint
        );
    }

    #[test]
    fn seamless_switch_updates_active_runtime_and_isolates_sessions_with_silent_context_bridge() {
        let (data, directory, host, profile) = bind();
        let codex = install(data.path(), None);
        let store = RuntimeInstanceStore::new(data.path());
        let mut acp_settings = preset(ManifestCatalog::get("antigravity_acp").unwrap()).settings;
        acp_settings.instance_id = "antigravity-acp-default".into();
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: acp_settings,
            })
            .unwrap();
        let acp = RuntimeBinding {
            kind: RuntimeKind::Acp,
            instance_id: Some("antigravity-acp-default".into()),
            acp_product_id: Some("antigravity_acp".into()),
            model: Some("gemini-4-neon".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        let workspace = profile.workspace_id.clone();
        let conv = profile.agent_conversation_id.clone().unwrap();
        let ws_path = directory.path().canonicalize().unwrap();
        fs::write(ws_path.join("notes.rs"), "pub fn note() {}\n").unwrap();

        // 1. Existing Peer Core conversation switches in-place to Codex via set_direct_thread_runtime and submit.
        let peer_turn = host
            .submit_user_input_with_runtime(
                &input(
                    &workspace,
                    "t1-peer",
                    "Ship seamless switch.\nDecision: Keep one thread.\nFile: notes.rs",
                ),
                Some(&RuntimeBinding::default()),
            )
            .unwrap();
        assert_eq!(peer_turn.locked_runtime.unwrap().kind, RuntimeKind::Peer);
        host.inputs
            .consume(&workspace, &conv, &host.conversations, true)
            .unwrap();
        let at = now_iso();
        for row in [
            json!({
                "id": "peer-reply-1", "kind": "agent_reply", "role": "assistant",
                "content": "Understood, Peer Core checked notes.rs.", "replyTo": ["input-t1-peer"],
                "createdAt": at,
                "runtimeIdentity": {
                    "runRuntimeKind": "peer", "runtimeInstanceId": "local:peer", "manifestId": "peer",
                    "runId": "turn-peer-1", "turnId": "turn-peer-1", "attemptId": "turn-peer-1",
                },
            }),
            json!({
                "id": "peer-secret", "kind": "agent_reply", "role": "assistant",
                "content": "Authorization: Bearer super-secret-token-xyz", "replyTo": ["input-t1-peer"],
                "createdAt": at,
            }),
            json!({
                "id": "peer-grant", "kind": "agent_reply", "role": "assistant",
                "content": "PermissionGrant grant-999", "replyTo": ["input-t1-peer"],
                "createdAt": at,
            }),
        ] {
            host.conversations
                .append_message_idempotent(&conv, &row, &at, None)
                .unwrap();
        }

        // Explicit in-place switch persists across projection reads before any new message is sent.
        let persisted = host
            .set_direct_thread_runtime(&workspace, Some(&conv), &acp)
            .unwrap();
        assert_eq!(persisted["ok"], true);
        assert_eq!(
            persisted["threadRuntime"]["lockedRuntime"]["instanceId"],
            "antigravity-acp-default"
        );
        assert_eq!(
            persisted["threadRuntime"]["runtimeCandidate"]["model"],
            "gemini-4-neon"
        );

        // 2. Submit directly on Codex (External Engine A) — no CONVERSATION_RUNTIME_LOCKED.
        let turn_a1 = host
            .submit_user_input_with_runtime(
                &input(&workspace, "t2-codex", "Implement backend switch."),
                Some(&codex),
            )
            .unwrap();
        assert_eq!(
            turn_a1.locked_runtime.as_ref().unwrap().kind,
            RuntimeKind::Codex
        );
        host.inputs
            .consume(&workspace, &conv, &host.conversations, true)
            .unwrap();
        let codex_sel =
            DirectRuntimeSelection::explicit(data.path(), "codex-default", None, None).unwrap();
        let codex_fp =
            crate::runtime_binding::instance_account_fingerprint(&codex_sel.instance, &ws_path);
        let is_codex = |id: &RuntimeFrozenIdentity| {
            id.run_runtime_kind == RuntimeKind::Codex
                && matches!(
                    id.runtime_instance_id.as_str(),
                    "local:codex" | "codex-default"
                )
                && id.instance_config_fingerprint.as_deref() == Some(codex_fp.as_str())
        };
        let prep_a1 = crate::runtime_binding::prepare_external_direct_turn(
            &host.conversations,
            &ws_path,
            &conv,
            &turn_a1,
            "codex",
            is_codex,
            crate::runtime_binding::ExternalResumeMode::DispatchSession,
        )
        .unwrap();
        assert_eq!(prep_a1.resume_session_id, None);
        assert!(
            prep_a1
                .prompt
                .contains("[Previous conversation context in this thread")
        );
        assert!(prep_a1.prompt.contains("Keep one thread."));
        assert!(prep_a1.prompt.contains("Peer Core checked notes.rs."));
        assert!(!prep_a1.prompt.contains("super-secret-token-xyz"));
        assert!(!prep_a1.prompt.contains("grant-999"));
        assert!(prep_a1.prompt.ends_with("Implement backend switch."));
        let bridge_len = prep_a1.prompt.len() - "Implement backend switch.".len();
        assert!(bridge_len <= peer_protocol::runtime_harness::MAX_HANDOFF_PACK_BYTES + 4);

        // Record Codex A1 dispatch + reply with session "codex-sess-1".
        let codex_identity = json!({
            "runRuntimeKind": "codex", "runtimeInstanceId": "local:codex", "manifestId": "codex",
            "instanceConfigFingerprint": codex_fp,
            "runId": "turn-a1", "turnId": "turn-a1", "attemptId": "turn-a1",
        });
        for row in [
            json!({
                "id": "a1-dispatch", "kind": "direct_tool_step", "role": "assistant", "content": "",
                "createdAt": at, "runtimeIdentity": codex_identity,
                "runtimeProtocol": {"phase": "dispatch", "status": "dispatched", "sessionId": "codex-sess-1"},
            }),
            json!({
                "id": "a1-reply", "kind": "agent_reply", "role": "assistant",
                "content": "Codex completed step A1.", "replyTo": ["input-t2-codex"],
                "createdAt": at, "runtimeIdentity": codex_identity,
            }),
        ] {
            host.conversations
                .append_message_idempotent(&conv, &row, &at, None)
                .unwrap();
        }

        // 3. Consecutive turn on same Codex (A -> A): MUST resume "codex-sess-1" and NOT inject summary.
        let turn_a2 = host
            .submit_user_input_with_runtime(
                &input(&workspace, "t3-codex-same", "Now run cargo test."),
                Some(&codex),
            )
            .unwrap();
        host.inputs
            .consume(&workspace, &conv, &host.conversations, true)
            .unwrap();
        let prep_a2 = crate::runtime_binding::prepare_external_direct_turn(
            &host.conversations,
            &ws_path,
            &conv,
            &turn_a2,
            "codex",
            is_codex,
            crate::runtime_binding::ExternalResumeMode::DispatchSession,
        )
        .unwrap();
        assert_eq!(prep_a2.resume_session_id.as_deref(), Some("codex-sess-1"));
        assert_eq!(prep_a2.prompt, "Now run cargo test.");
        assert!(!prep_a2.prompt.contains("[Previous conversation context"));

        // 4. Switch external A -> external B (Codex -> Antigravity ACP):
        // B must NOT reuse "codex-sess-1" and MUST receive silent context bridge with A's reply.
        let turn_b1 = host
            .submit_user_input_with_runtime(
                &input(&workspace, "t4-acp", "Review Codex changes."),
                Some(&acp),
            )
            .unwrap();
        assert_eq!(
            turn_b1.locked_runtime.as_ref().unwrap().instance_id,
            "antigravity-acp-default"
        );
        host.inputs
            .consume(&workspace, &conv, &host.conversations, true)
            .unwrap();
        let acp_sel =
            DirectRuntimeSelection::explicit(data.path(), "antigravity-acp-default", None, None)
                .unwrap();
        let acp_fp =
            crate::runtime_binding::instance_account_fingerprint(&acp_sel.instance, &ws_path);
        let is_acp = |id: &RuntimeFrozenIdentity| {
            id.run_runtime_kind == RuntimeKind::Acp
                && id.runtime_instance_id == "antigravity-acp-default"
                && id.instance_config_fingerprint.as_deref() == Some(acp_fp.as_str())
        };
        let prep_b1 = crate::runtime_binding::prepare_external_direct_turn(
            &host.conversations,
            &ws_path,
            &conv,
            &turn_b1,
            "antigravity_acp",
            is_acp,
            crate::runtime_binding::ExternalResumeMode::DispatchSession,
        )
        .unwrap();
        assert_eq!(prep_b1.resume_session_id, None);
        assert!(
            prep_b1
                .prompt
                .contains("[Previous conversation context in this thread")
        );
        assert!(prep_b1.prompt.contains("Codex completed step A1."));
        assert!(prep_b1.prompt.ends_with("Review Codex changes."));

        // Record ACP B1 dispatch + reply with session "acp-sess-1".
        let acp_identity = json!({
            "runRuntimeKind": "acp", "runtimeInstanceId": "antigravity-acp-default", "manifestId": "antigravity_acp",
            "instanceConfigFingerprint": acp_fp,
            "runId": "turn-b1", "turnId": "turn-b1", "attemptId": "turn-b1",
        });
        for row in [
            json!({
                "id": "b1-dispatch", "kind": "direct_tool_step", "role": "assistant", "content": "",
                "createdAt": at, "runtimeIdentity": acp_identity,
                "runtimeProtocol": {"phase": "dispatch", "status": "dispatched", "sessionId": "acp-sess-1"},
            }),
            json!({
                "id": "b1-reply", "kind": "agent_reply", "role": "assistant",
                "content": "Antigravity spotted an edge case in notes.rs.", "replyTo": ["input-t4-acp"],
                "createdAt": at, "runtimeIdentity": acp_identity,
            }),
        ] {
            host.conversations
                .append_message_idempotent(&conv, &row, &at, None)
                .unwrap();
        }

        // 5. Round-trip A -> B -> A: returning to Codex MUST NOT resume stale "codex-sess-1",
        // and MUST open a fresh session with a summary that includes B's reply!
        let turn_a3 = host
            .submit_user_input_with_runtime(
                &input(
                    &workspace,
                    "t5-codex-return",
                    "Fix the edge case Antigravity found.",
                ),
                Some(&codex),
            )
            .unwrap();
        host.inputs
            .consume(&workspace, &conv, &host.conversations, true)
            .unwrap();
        let prep_a3 = crate::runtime_binding::prepare_external_direct_turn(
            &host.conversations,
            &ws_path,
            &conv,
            &turn_a3,
            "codex",
            is_codex,
            crate::runtime_binding::ExternalResumeMode::DispatchSession,
        )
        .unwrap();
        assert_eq!(prep_a3.resume_session_id, None);
        assert!(
            prep_a3
                .prompt
                .contains("[Previous conversation context in this thread")
        );
        assert!(
            prep_a3
                .prompt
                .contains("Antigravity spotted an edge case in notes.rs.")
        );
        assert!(
            prep_a3
                .prompt
                .ends_with("Fix the edge case Antigravity found.")
        );
    }

    #[test]
    fn item329_external_image_admission_no_orphan_blobs_empty_thread_and_handoff_placeholders() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let (dir, _ws_dir, host, profile) = bind();
        let workspace = profile.workspace_id.clone();
        let codex_binding = install(dir.path(), None);
        let store = RuntimeInstanceStore::new(dir.path());
        for (manifest_id, instance_id) in [
            ("antigravity_acp", "antigravity-acp-default"),
            ("claude_code", "claude-code-default"),
        ] {
            let mut settings = preset(ManifestCatalog::get(manifest_id).unwrap()).settings;
            settings.instance_id = instance_id.into();
            store
                .upsert(RuntimeInstanceUpsertInput {
                    expected_revision: Some(store.list().unwrap().revision),
                    instance: settings,
                })
                .unwrap();
        }
        let acp_binding = RuntimeBinding {
            kind: RuntimeKind::Acp,
            instance_id: Some("antigravity-acp-default".into()),
            acp_product_id: Some("antigravity_acp".into()),
            ..RuntimeBinding::default()
        };
        let claude_binding = RuntimeBinding {
            kind: RuntimeKind::ClaudeCode,
            instance_id: Some("claude-code-default".into()),
            ..RuntimeBinding::default()
        };

        let mut large_png = b"\x89PNG\r\n\x1a\n".to_vec();
        large_png.resize(
            crate::attachments::INLINE_IMAGE_THRESHOLD_BYTES + 2048,
            0x7A,
        );
        let large_png_url = format!("data:image/png;base64,{}", STANDARD.encode(&large_png));
        let valid_large_image = json!({
            "id": "img-large",
            "name": "screenshot.png",
            "mimeType": "image/png",
            "size": large_png.len(),
            "kind": "image",
            "dataUrl": large_png_url,
        });
        let fake_large_png = json!({
            "id": "img-bad",
            "name": "tampered.png",
            "mimeType": "image/png",
            "size": 40_000,
            "kind": "image",
            "dataUrl": format!("data:image/png;base64,{}", STANDARD.encode(vec![0x41u8; 40_000])),
        });

        let blob_dir = dir
            .path()
            .join("project-runtime")
            .join(&workspace)
            .join("attachment-blobs");

        // 1. Rejected external input (tampered PNG magic) MUST leave zero orphan blobs on disk.
        let mut bad_req = input(&workspace, "bad-img-1", "?");
        bad_req.attachments = vec![fake_large_png];
        let err = host
            .submit_user_input_with_runtime(&bad_req, Some(&acp_binding))
            .unwrap_err();
        assert_eq!(err.code, "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED");
        assert!(
            !blob_dir.exists() || std::fs::read_dir(&blob_dir).unwrap().next().is_none(),
            "rejected submission must not leave orphan blobs"
        );

        // 2. Cached Some(false) ACP engine rejects images with CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED and leaves no orphan blob.
        let acp_selection =
            DirectRuntimeSelection::resolve_or_discovered(dir.path(), &acp_binding).unwrap();
        peer_runtime::harness::record_image_input_support(&acp_selection.instance, Some(false));
        let mut denied_req = input(&workspace, "denied-img-1", "?");
        denied_req.attachments = vec![valid_large_image.clone()];
        let err = host
            .submit_user_input_with_runtime(&denied_req, Some(&acp_binding))
            .unwrap_err();
        assert_eq!(err.code, "CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
        assert!(
            !blob_dir.exists() || std::fs::read_dir(&blob_dir).unwrap().next().is_none(),
            "image-unsupported rejection must not leave orphan blobs"
        );

        // 3. Image-capable ACP, Codex, and ClaudeCode engines all accept valid images.
        peer_runtime::harness::record_image_input_support(&acp_selection.instance, Some(true));
        let mut ok_acp = input(&workspace, "ok-img-acp", "?");
        ok_acp.attachments = vec![valid_large_image.clone()];
        let accepted_acp = host
            .submit_user_input_with_runtime(&ok_acp, Some(&acp_binding))
            .unwrap();
        assert_eq!(
            accepted_acp.locked_runtime.as_ref().unwrap().kind,
            RuntimeKind::Acp
        );
        assert!(blob_dir.exists() && std::fs::read_dir(&blob_dir).unwrap().next().is_some());

        let mut ok_codex = input(&workspace, "ok-img-codex", "look");
        ok_codex.attachments = vec![valid_large_image.clone()];
        let accepted_codex = host
            .submit_user_input_with_runtime(&ok_codex, Some(&codex_binding))
            .unwrap();
        assert_eq!(
            accepted_codex.locked_runtime.as_ref().unwrap().kind,
            RuntimeKind::Codex
        );

        let mut ok_claude = input(&workspace, "ok-img-claude", "");
        ok_claude.attachments = vec![valid_large_image.clone()];
        let accepted_claude = host
            .submit_user_input_with_runtime(&ok_claude, Some(&claude_binding))
            .unwrap();
        assert_eq!(
            accepted_claude.locked_runtime.as_ref().unwrap().kind,
            RuntimeKind::ClaudeCode
        );

        // 4. RuntimeState::Empty with default external runtime MUST NOT silently downgrade to Peer.
        let (dir2, _ws_dir2, host2, profile2) = bind();
        let _codex2 = install(dir2.path(), None);
        let store2 = RuntimeInstanceStore::new(dir2.path());
        let snapshot2 = store2.list().unwrap();
        store2
            .set_default("codex-default", snapshot2.revision)
            .unwrap();
        let mut first_img_turn = input(
            &profile2.workspace_id,
            "empty-default-codex",
            "first turn with screenshot",
        );
        first_img_turn.attachments = vec![valid_large_image.clone()];
        let routed = host2
            .submit_user_input_with_runtime(&first_img_turn, None)
            .unwrap();
        assert_eq!(
            routed.locked_runtime.as_ref().unwrap().kind,
            RuntimeKind::Codex,
            "default external engine supporting images must not downgrade to peer-builtin"
        );

        // 5. HandoffFacts::observe preserves [attached image: ...] for image+text and image-only turns without leaking base64.
        let mut facts = HandoffFacts::default();
        facts.observe(&json!({
            "role": "user",
            "kind": "user_input",
            "content": "Why is this grey?",
            "attachments": [valid_large_image],
        }));
        facts.observe(&json!({
            "role": "user",
            "kind": "user_input",
            "content": "",
            "attachments": [{
                "kind": "image",
                "name": "only-shot.png",
                "mimeType": "image/png",
                "dataUrl": large_png_url,
            }],
        }));
        let joined = facts.recent.iter().cloned().collect::<Vec<_>>().join("\n");
        assert!(joined.contains("Why is this grey? [attached image: screenshot.png, image/png]"));
        assert!(joined.contains("[attached image: only-shot.png, image/png]"));
        assert!(!joined.contains("base64"));
        assert!(!joined.contains("iVBOR"));
        assert_eq!(facts.goal, "[attached image: only-shot.png, image/png]");
    }
}
