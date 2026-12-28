//! Single ordinary-run owner in the original Conversation index. The index
//! records execution facts; permissions and results remain their original Stores.
#[cfg(test)]
use crate::durable_jsonl as log;
use crate::{
    ConversationModelSelection, ConversationStore, HistorySnapshot, StoreError,
    conversation_records::ConversationRecords,
    conversation_write::{locks, timestamp},
    files,
};
use peer_protocol::{
    ConversationDispatchPhase as DispatchPhase, ConversationExecution,
    ConversationExecutionIdentity, ConversationExecutionPhase as Phase, ConversationPendingTool,
    ConversationStopObservation, NativeOwnedProcess, NativeProcessRecorder, RuntimeTurnUsage,
    background_shell_handle, normalize_conversation_execution,
};
use serde_json::Value;
use std::{path::PathBuf, sync::atomic::AtomicBool};
mod background_shell;
mod hooks;
pub use hooks::{ConversationHookRecord, conversation_hook_observation, conversation_hook_process};
mod recovery;
pub use recovery::ConversationRecovery;
mod shell_session;

/// Host intent, not a deserializable command or a reusable permission.
pub struct NewConversationExecution<'a> {
    pub stream_id: &'a str,
    pub engine: &'a str,
    pub owner: &'a NativeProcessRecorder,
    pub attribution: &'a Value,
    pub selected_model: Option<&'a ConversationModelSelection<'a>>,
    pub at: &'a str,
}
/// A failed initial publication retains only the genuinely minted, empty
/// claim. This capability can close that exact unstarted claim, never dispatch.
pub struct EmptyConversationClaim {
    directory: PathBuf,
    location: (u64, u64),
    run: ConversationExecution,
}
pub struct ConversationClaimFailure {
    error: StoreError,
    cleanup: Option<Box<EmptyConversationClaim>>,
}
impl std::fmt::Debug for ConversationClaimFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationClaimFailure")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}
impl ConversationClaimFailure {
    pub fn code(&self) -> &'static str {
        self.error.code()
    }
    pub fn error(&self) -> StoreError {
        self.error
    }
    pub fn into_cleanup(self) -> Option<EmptyConversationClaim> {
        self.cleanup.map(|claim| *claim)
    }
}
impl EmptyConversationClaim {
    pub fn close_unstarted(self, store: &ConversationStore, at: &str) -> Result<(), StoreError> {
        if std::fs::canonicalize(&store.directory).map_err(|_| StoreError::ExecutionChanged)?
            != self.directory
        {
            return Err(StoreError::ExecutionChanged);
        }
        let mut guard = store.try_conversation_recovery(&self.run.identity.conversation_id)?;
        if guard.token.recovery_directory != Some(self.location)
            || guard.current(store)? != self.run
        {
            return Err(StoreError::ExecutionChanged);
        }
        guard.close_admission(store, at)?;
        guard.finish_stop(store, at)?;
        guard.commit_usage(store, at)?;
        Ok(())
    }
}
/// Read-only identity of the original live execution. Unlike the token it
/// cannot append conversation records, control the run or authorize dispatch.
pub struct PeerEndpoint {
    directory: PathBuf,
    pub(crate) identity: ConversationExecutionIdentity,
    pub(crate) owner: NativeProcessRecorder,
    revision: u64,
}
impl PeerEndpoint {
    pub fn observe(&self, store: &ConversationStore) -> Option<&ConversationExecutionIdentity> {
        let run = store
            .read_conversation_execution(&self.identity.conversation_id)
            .ok()??;
        (run.identity == self.identity
            && run.owner == self.owner
            && run.phase == Phase::Active
            && run.engine == "peer-native"
            && run.stop.is_none()
            && run.revision == self.revision)
            .then_some(&self.identity)
    }

    /// Read-only continuity at a native loop boundary. Usage publication can
    /// advance the Host's token after opening. Do not refresh the original
    /// endpoint or allow this observation to pin a dispatch.
    pub fn matches_live_token(
        &self,
        store: &ConversationStore,
        token: &ConversationExecutionToken,
    ) -> bool {
        self.directory == token.directory
            && store.directory.canonicalize().as_ref().ok() == Some(&self.directory)
            && self.identity == token.identity
            && self.owner == token.owner
            && self.revision <= token.revision
            && token
                .peer_endpoint()
                .is_some_and(|current| current.observe(store).is_some())
    }

    // Only a live token can bind this endpoint. Exclude a
    // concurrent stop or replacement using the same locks as locks(), in the
    // same order, but never wait with the Matter writer on loan.
    pub(crate) fn try_hold_opening(
        &self,
        home: &std::path::Path,
    ) -> Option<[crate::DirectoryLock; 2]> {
        let store = ConversationStore::new(home);
        if store.directory.canonicalize().ok()? != self.directory {
            return None;
        }
        let id = &self.identity.conversation_id;
        let acquire = |file: &str| {
            crate::DirectoryLock::acquire(
                &self.directory.join(file),
                std::time::Duration::ZERO,
                None,
            )
            .ok()
        };
        let locks = [acquire("index.jsonl")?, acquire(&format!("{id}.jsonl"))?];
        let run = store.read_conversation_execution(id).ok()??;
        if run.phase != Phase::Active
            || run.stop.is_some()
            || run.engine != "peer-native"
            || run.identity != self.identity
            || run.owner != self.owner
            || run.revision != self.revision
            || locks.iter().any(|lock| lock.check_owned().is_err())
        {
            return None;
        }
        Some(locks)
    }
}

/// An owned run can be reopened after a Store-only uncertain publication. No
/// public fields, Clone or Deserialize permit another run to mint this token.
pub struct ConversationExecutionToken {
    directory: PathBuf,
    identity: ConversationExecutionIdentity,
    owner: NativeProcessRecorder,
    revision: u64,
    // Present only inside the non-dispatchable recovery guard. This binds all
    // control facts, including edits by writers that fail to bump revision.
    recovery_control: Option<ConversationExecution>,
    recovery_directory: Option<(u64, u64)>,
}
impl ConversationExecutionToken {
    pub fn peer_endpoint(&self) -> Option<PeerEndpoint> {
        (self.recovery_control.is_none() && self.recovery_directory.is_none()).then(|| {
            PeerEndpoint {
                directory: self.directory.clone(),
                identity: self.identity.clone(),
                owner: self.owner.clone(),
                revision: self.revision,
            }
        })
    }

    pub(crate) fn try_hold_opening(
        &self,
        home: &std::path::Path,
    ) -> Option<[crate::DirectoryLock; 2]> {
        self.peer_endpoint()?.try_hold_opening(home)
    }

    fn check_recovery_directory(&self) -> Result<(), StoreError> {
        if let Some(expected) = self.recovery_directory
            && crate::platform::directory_path_identity(&self.directory)
                .map_err(|_| StoreError::ExecutionChanged)?
                != expected
        {
            return Err(StoreError::ExecutionChanged);
        }
        Ok(())
    }
    pub fn identity(&self) -> &ConversationExecutionIdentity {
        &self.identity
    }
    pub fn owner(&self) -> &NativeProcessRecorder {
        &self.owner
    }
}
/// Created only after an actual metadata-only write. A Host may return this
/// receipt to cognition; a JSON object or provider result cannot manufacture it.
pub struct ConversationMetadataPublication {
    conversation: String,
    content_revision: u64,
    before: HistorySnapshot,
    after: HistorySnapshot,
}
impl ConversationMetadataPublication {
    pub fn advance(
        &self,
        conversation: &str,
        revision: u64,
        source: &str,
    ) -> Result<&str, StoreError> {
        if conversation != self.conversation
            || revision != self.content_revision
            || source != self.before.source_revision
        {
            return Err(StoreError::ContextConflict);
        }
        Ok(&self.after.source_revision)
    }
    /// Advance the exact source witnessed by the execution, preserving its local history window.
    pub fn advance_execution(&self, expected: &mut HistorySnapshot) -> Result<(), StoreError> {
        if !self.before.same_execution_source(expected) {
            return Err(StoreError::ContextConflict
                .log_storage_error("conversation", "publication_predecessor"));
        }
        let mut next = self.after.source_only();
        std::mem::swap(&mut expected.history.messages, &mut next.history.messages);
        *expected = next;
        Ok(())
    }

    pub fn chain(self, next: Self) -> Result<Self, StoreError> {
        if self.conversation != next.conversation
            || self.content_revision != next.content_revision
            || !next.before.same_execution_source(&self.after)
        {
            return Err(StoreError::ContextConflict);
        }
        Ok(Self {
            after: next.after,
            ..self
        })
    }
}
pub struct ConversationUsageReceipt {
    directory: PathBuf,
    owner: NativeProcessRecorder,
    identity: ConversationExecutionIdentity,
    usage: Option<RuntimeTurnUsage>,
    attribution: Value,
    receipt: Option<Value>,
}
impl ConversationUsageReceipt {
    pub fn receipt(&self) -> Option<&Value> {
        self.receipt.as_ref()
    }
}
pub(crate) fn decode(
    meta: &Value,
    conversation: &str,
) -> Result<Option<ConversationExecution>, StoreError> {
    let Some(value) = meta.get("runtimeExecution") else {
        return Ok(None);
    };
    let run = normalize_conversation_execution(value).map_err(|_| StoreError::ExecutionInvalid)?;
    if run.identity.conversation_id != conversation {
        return Err(StoreError::ExecutionInvalid);
    }
    Ok(Some(run))
}
/// Core-created sibling threads share the primary Bot's workspace policy.
pub fn is_project_direct_conversation(metadata: &Value, workspace: &str, root: &str) -> bool {
    metadata["role"] == "project_agent"
        && metadata["workspaceId"] == workspace
        && metadata["parentConversationId"].is_null()
        && if metadata["id"] == root {
            matches!(metadata["mode"].as_str(), Some("project_agent" | "chat"))
        } else {
            metadata["directConversationRoot"] == root && metadata["mode"] == "project_agent"
        }
}

impl ConversationStore {
    pub fn read_conversation_execution(
        &self,
        id: &str,
    ) -> Result<Option<ConversationExecution>, StoreError> {
        Ok(self.read_conversation_execution_and_metadata(id)?.0)
    }

    /// Read the execution and its conversation binding from the same index row.
    pub fn read_conversation_execution_and_metadata(
        &self,
        id: &str,
    ) -> Result<(Option<ConversationExecution>, Value), StoreError> {
        if let Some(f) = &self.foreground {
            let (_, run, meta) = f.view(id)?;
            return Ok((run, meta));
        }

        let meta = self
            .read_metadata(id)?
            .metadata
            .ok_or(StoreError::NotFound)?;
        Ok((decode(&meta, id)?, meta))
    }
    pub fn claim_conversation_execution(
        &self,
        expected: &HistorySnapshot,
        intent: &NewConversationExecution<'_>,
        cancel: Option<&AtomicBool>,
    ) -> Result<
        (ConversationExecutionToken, ConversationMetadataPublication),
        ConversationClaimFailure,
    > {
        self.claim_execution(expected, intent, None, None, cancel)
    }
    /// Continue only the exact execution observed before an interactive submit.
    /// The original record and stopped state are checked under the write lock.
    pub fn claim_resumed_conversation_execution(
        &self,
        expected: &HistorySnapshot,
        intent: &NewConversationExecution<'_>,
        stopped: &ConversationExecution,
        cancel: Option<&AtomicBool>,
    ) -> Result<
        (ConversationExecutionToken, ConversationMetadataPublication),
        ConversationClaimFailure,
    > {
        self.claim_execution(expected, intent, Some(stopped), None, cancel)
    }
    /// Host-only entry for the Bot's actual conversation or a Matter thread it owns.
    pub fn claim_project_turn_execution(
        &self,
        expected: &HistorySnapshot,
        intent: &NewConversationExecution<'_>,
        workspace: &str,
        bot_conversation: &str,
        recovery_from: Option<&ConversationExecution>,
    ) -> Result<
        (ConversationExecutionToken, ConversationMetadataPublication),
        ConversationClaimFailure,
    > {
        if let Some(f) = &self.foreground {
            return (|| {
                let id = &expected.history.conversation_id;
                let (_, prior, meta) = f.view(id)?;
                if prior.is_some()
                    || f.surrendered()?.as_ref().map(|(run, _, _)| run) != recovery_from
                    || meta["workspaceId"] != workspace
                    || intent.engine != "peer-native"
                    || !timestamp(intent.at)
                {
                    return Err(StoreError::ExecutionChanged);
                }
                let run = ConversationExecution {
                    schema_version: 1,
                    identity: ConversationExecutionIdentity {
                        conversation_id: id.clone(),
                        stream_id: intent.stream_id.into(),
                    },
                    engine: intent.engine.into(),
                    owner: intent.owner.clone(),
                    revision: 1,
                    phase: Phase::Active,
                    pending_tools: vec![],
                    handles: vec![],
                    usage: None,
                    unknown_usage: false,
                    attribution: intent.attribution.clone(),
                    usage_committed: true,
                    stop: None,
                    updated_at: intent.at.into(),
                };

                let after = f.publish(&run, expected)?;
                let token = ConversationExecutionToken {
                    directory: self.directory.clone(),
                    identity: run.identity,
                    owner: run.owner,
                    revision: 1,
                    recovery_control: None,
                    recovery_directory: None,
                };
                Ok((
                    token,
                    ConversationMetadataPublication {
                        conversation: id.clone(),
                        content_revision: expected.history.content_revision,
                        before: expected.source_only(),
                        after,
                    },
                ))
            })()
            .map_err(|error| ConversationClaimFailure {
                error,
                cleanup: None,
            });
        }

        self.claim_execution(
            expected,
            intent,
            recovery_from,
            Some((workspace, bot_conversation, false)),
            None,
        )
    }

    /// The runtime verifies the checkout and the real dispatch parent's Bot
    /// ownership. Recheck that exact parent while atomically claiming the turn.
    pub fn claim_worker_tool_execution(
        &self,
        expected: &HistorySnapshot,
        intent: &NewConversationExecution<'_>,
        workspace: &str,
        verified_dispatch_parent: &str,
    ) -> Result<
        (ConversationExecutionToken, ConversationMetadataPublication),
        ConversationClaimFailure,
    > {
        self.claim_execution(
            expected,
            intent,
            None,
            Some((workspace, verified_dispatch_parent, true)),
            None,
        )
    }

    fn claim_execution(
        &self,
        expected: &HistorySnapshot,
        intent: &NewConversationExecution<'_>,
        stopped: Option<&ConversationExecution>,
        project: Option<(&str, &str, bool)>,
        cancel: Option<&AtomicBool>,
    ) -> Result<
        (ConversationExecutionToken, ConversationMetadataPublication),
        ConversationClaimFailure,
    > {
        let mut cleanup = None;
        let result = (|| {
            let id = &expected.history.conversation_id;
            let directory = self.write_directory()?;
            let _held = locks(&directory, Some(id), cancel)?;
            let records = ConversationRecords::open(&directory, id, cancel)?;
            let count = records.scan(cancel, |_, _, _| Ok(()))?;
            if records.indexed_count(count)? != count {
                return Err(StoreError::CommitUncertain);
            }
            let current = records.snapshot(Vec::new());
            if !current.same_execution_source(expected) {
                return Err(StoreError::VersionChanged);
            }
            if records.excluded().is_some() {
                return Err(StoreError::StreamStateInvalid);
            }
            let mut metadata = records.row.metadata.clone();
            let scope_matches = if let Some((workspace, parent, worker)) = project {
                let role = metadata["role"].as_str();
                let mode = metadata["mode"].as_str();
                let bound = match (worker, role) {
                    (true, Some("work_session")) => {
                        metadata["parentConversationId"] == parent && mode == Some("goal")
                    }
                    (false, Some("project_agent")) => {
                        is_project_direct_conversation(&metadata, workspace, parent)
                    }
                    (
                        false,
                        Some("matter_thread" | "group_speaker" | "bus_delivery" | "routine_run"),
                    ) => {
                        metadata["parentConversationId"] == parent && mode == Some("project_agent")
                    }
                    _ => false,
                };
                bound
                    && metadata["workspaceId"] == workspace
                    && intent.engine == "peer-native"
                    && intent.selected_model.is_none()
                    && intent.attribution["role"] == metadata["role"]
                    && intent.attribution["workspaceId"] == workspace
            } else {
                (metadata["role"].is_null() || metadata["role"] == "chat")
                    && metadata["parentConversationId"].is_null()
                    && (intent.attribution["role"].is_null()
                        || intent.attribution["role"] == "chat")
            };
            if !scope_matches {
                return Err(StoreError::OutOfScope);
            }
            let current_run = decode(&metadata, id)?;
            if current_run.as_ref().is_some_and(|run| {
                let reissuing = project.is_some()
                    && stopped == Some(run)
                    && run.owner.host_id != intent.owner.host_id;
                !run.permits_new_run() || run.identity.stream_id == intent.stream_id && !reissuing
            }) {
                return Err(StoreError::ExecutionBusy);
            }
            if let Some(stopped) = stopped {
                let current = current_run
                    .as_ref()
                    .ok_or(StoreError::ExecutionUnrecorded)?;
                if stopped != current {
                    return Err(StoreError::ExecutionChanged);
                }
            }
            if intent
                .selected_model
                .is_some_and(|model| !model.matches(&metadata))
            {
                return Err(StoreError::VersionChanged);
            }
            if !timestamp(intent.at) {
                return Err(StoreError::InvalidInput);
            }
            let run = ConversationExecution {
                schema_version: 1,
                identity: ConversationExecutionIdentity {
                    conversation_id: id.clone(),
                    stream_id: intent.stream_id.into(),
                },
                engine: intent.engine.into(),
                owner: intent.owner.clone(),
                revision: 1,
                phase: Phase::Active,
                pending_tools: vec![],
                handles: vec![],
                usage: None,
                unknown_usage: false,
                attribution: intent.attribution.clone(),
                usage_committed: true,
                stop: None,
                updated_at: intent.at.into(),
            };
            let raw = serde_json::to_value(&run).map_err(|_| StoreError::ExecutionInvalid)?;
            normalize_conversation_execution(&raw).map_err(|_| StoreError::ExecutionInvalid)?;
            metadata["runtimeExecution"] = raw;
            cleanup = Some(Box::new(EmptyConversationClaim {
                directory: directory.clone(),
                location: crate::platform::directory_path_identity(&directory)
                    .map_err(|_| StoreError::ReadFailed)?,
                run: run.clone(),
            }));
            let receipt = Self::publish_execution_metadata(&records, &metadata, cancel)?;
            #[cfg(feature = "test-fixtures")]
            if directory
                .parent()
                .is_some_and(|p| p.join(".native-cli-fixture").is_file())
                && std::env::var("PEER_CONVERSATION_EXECUTION_FAULT").as_deref()
                    == Ok("uncertain_claim")
            {
                return Err(StoreError::CommitUncertain);
            }
            cleanup = None;
            let token = ConversationExecutionToken {
                directory,
                identity: run.identity,
                owner: run.owner,
                revision: 1,
                recovery_control: None,
                recovery_directory: None,
            };
            Ok((token, receipt))
        })();
        result.map_err(|error| ConversationClaimFailure { error, cleanup })
    }
    fn publish_execution_metadata(
        records: &ConversationRecords<'_>,
        metadata: &Value,
        cancel: Option<&AtomicBool>,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        let current = records.snapshot(Vec::new());
        let publish_error = |error: StoreError| error.log_storage_error("conversation", "publish");
        let (index, encoded) = records
            .prepare_index(metadata, cancel)
            .map_err(publish_error)?;
        crate::conversation_records::publish_index(
            &records.index,
            index,
            &records.row.version,
            cancel,
            || records.check(),
        )
        .map_err(publish_error)?;
        let finish = (|| {
            #[cfg(feature = "test-fixtures")]
            if records
                .index
                .parent()
                .and_then(std::path::Path::parent)
                .is_some_and(|p| p.join(".native-cli-fixture").is_file())
                && std::env::var("PEER_CONVERSATION_EXECUTION_FAULT").as_deref()
                    == Ok("after_index")
            {
                std::process::exit(87);
            }
            if files::identity(&records.body)? != records.body_version
                || files::identity(&records.stream)? != records.stream_version
            {
                return Err(StoreError::VersionChanged);
            }
            let fresh = records.published_snapshot(
                records.revision,
                Some(&encoded),
                records.excluded().map(str::to_owned),
                Vec::new(),
            )?;
            Ok(ConversationMetadataPublication {
                conversation: records.id.to_owned(),
                content_revision: records.revision,
                before: current,
                after: fresh,
            })
        })();
        finish.map_err(|error: StoreError| {
            publish_error(error);
            StoreError::CommitUncertain
        })
    }
    fn mutate_execution(
        &self,
        token: &mut ConversationExecutionToken,
        at: &str,
        cancel: Option<&AtomicBool>,
        change: impl FnOnce(&mut ConversationExecution, &HistorySnapshot) -> Result<(), StoreError>,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        if let Some(f) = &self.foreground {
            let id = &token.identity.conversation_id;
            let (before, run, _) = f.view(id)?;
            let mut run = run.ok_or(StoreError::ExecutionChanged)?;
            if !timestamp(at)
                || run.identity != token.identity
                || run.owner != token.owner
                || run.revision != token.revision
                || token.directory != self.directory
            {
                return Err(StoreError::ExecutionChanged);
            }
            // The native usage acknowledgement can be a no-op after a proven
            // stop. Never reopen a closed private recorder just to bump revision.
            let stopped = run.permits_new_run().then(|| run.clone());
            change(&mut run, &before)?;
            if stopped.as_ref() == Some(&run) {
                return Ok(ConversationMetadataPublication {
                    conversation: id.clone(),
                    content_revision: before.history.content_revision,
                    after: f.view(id)?.0,
                    before,
                });
            }

            run.revision += 1;
            run.updated_at = at.into();
            let after = f.publish(&run, &before)?;
            token.revision = run.revision;
            return Ok(ConversationMetadataPublication {
                conversation: id.clone(),
                content_revision: before.history.content_revision,
                before,
                after,
            });
        }

        token.check_recovery_directory()?;
        if !timestamp(at) || self.write_directory()? != token.directory {
            return Err(StoreError::ExecutionChanged);
        }
        let id = &token.identity.conversation_id;
        let directory = &token.directory;
        let _held = locks(directory, Some(id), cancel)?;
        token.check_recovery_directory()?;
        let records = ConversationRecords::open(directory, id, cancel)?;
        let mut metadata = records.row.metadata.clone();
        let mut run = decode(&metadata, id)?.ok_or(StoreError::ExecutionChanged)?;
        if run.identity != token.identity
            || run.owner != token.owner
            || run.revision != token.revision
            || token
                .recovery_control
                .as_ref()
                .is_some_and(|expected| expected != &run)
        {
            return Err(StoreError::ExecutionChanged);
        }
        let mut messages = Vec::new();
        let count = records.scan(cancel, |_, row, committed| {
            if committed
                && let Some(row) = row
                && let Some(id) = row["id"].as_str()
                && run
                    .pending_tools
                    .iter()
                    .any(|pending| pending.message_id == id)
            {
                if messages.iter().any(|message: &Value| message["id"] == id) {
                    return Err(StoreError::HistoryCorrupt);
                }
                messages.push(row);
            }
            Ok(())
        })?;
        if records.indexed_count(count)? != count {
            return Err(StoreError::CommitUncertain);
        }
        let current = records.snapshot(messages);
        change(&mut run, &current)?;
        run.revision = run
            .revision
            .checked_add(1)
            .filter(|n| *n <= 9_007_199_254_740_991)
            .ok_or(StoreError::ExecutionInvalid)?;
        run.updated_at = at.into();
        let raw = serde_json::to_value(&run).map_err(|_| StoreError::ExecutionInvalid)?;
        normalize_conversation_execution(&raw).map_err(|_| StoreError::ExecutionInvalid)?;
        metadata["runtimeExecution"] = raw;
        token.check_recovery_directory()?;
        let receipt = Self::publish_execution_metadata(&records, &metadata, cancel)?;
        token.revision = run.revision;
        if token.recovery_control.is_some() {
            token.recovery_control = Some(run);
        }
        Ok(receipt)
    }
    /// Re-read only the same owned run after indeterminate Store publication.
    /// This cannot transfer ownership, confirm an effect, or bypass run phase.
    pub fn refresh_conversation_execution(
        &self,
        token: &mut ConversationExecutionToken,
    ) -> Result<ConversationExecution, StoreError> {
        if self.write_directory()? != token.directory {
            return Err(StoreError::ExecutionChanged);
        }
        let run = self
            .read_conversation_execution(&token.identity.conversation_id)?
            .ok_or(StoreError::ExecutionChanged)?;
        if run.identity != token.identity
            || run.owner != token.owner
            || run.revision < token.revision
        {
            return Err(StoreError::ExecutionChanged);
        }
        token.revision = run.revision;
        Ok(run)
    }
    pub fn observe_conversation_usage(
        &self,
        token: &mut ConversationExecutionToken,
        usage: &RuntimeTurnUsage,
        unknown: bool,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            if run.phase != Phase::Active {
                return Err(StoreError::ExecutionChanged);
            }
            if let Some(old) = &run.usage
                && (usage.provider_request_count < old.provider_request_count
                    || usage.amounts.input_tokens < old.amounts.input_tokens
                    || usage.amounts.output_tokens < old.amounts.output_tokens
                    || usage.amounts.cache_read_tokens < old.amounts.cache_read_tokens
                    || usage.amounts.cache_write_tokens < old.amounts.cache_write_tokens
                    || !usage.request_breakdown.starts_with(&old.request_breakdown))
            {
                return Err(StoreError::UsageConflict);
            }
            run.usage = Some(usage.clone());
            run.unknown_usage |= unknown;
            run.usage_committed = !usage.billable_observation();
            Ok(())
        })
    }
    pub fn prepare_conversation_tool(
        &self,
        token: &mut ConversationExecutionToken,
        call: &ConversationPendingTool,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, cancel, |run, history| {
            if run.phase != Phase::Active
                || call.phase != DispatchPhase::Prepared
                || call.native_process.is_some()
                || run.pending_tools.iter().any(|pending| {
                    background_shell::startup_result(run, history, pending).is_none()
                })
            {
                return Err(StoreError::ExecutionBusy);
            }
            run.pending_tools.push(call.clone());
            Ok(())
        })
    }
    /// Admit only the one-time dialog decision for an already dispatched input.
    /// Both the live Host and these durable facts must identify the same blocked call.
    pub fn prepare_browser_dialog_decision(
        &self,
        token: &mut ConversationExecutionToken,
        call: &ConversationPendingTool,
        dialog_id: &str,
        grant: &str,
        input: &Value,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, history| {
            let [parent] = run.pending_tools.as_slice() else {
                return Err(StoreError::ExecutionBusy);
            };
            if run.phase != Phase::Active
                || parent.capability_id != "local.browser.interact"
                || parent.phase != DispatchPhase::Dispatching
                || call.capability_id != "local.browser.dialog"
                || call.phase != DispatchPhase::Prepared
                || call.native_process.is_some()
                || call.admission.is_none()
                || call.admission != parent.admission
                || parent.tool_call_id == call.tool_call_id
                || parent.message_id == call.message_id
                || input["toolCallId"] != parent.tool_call_id
                || !run.handles.iter().any(|h| {
                    h["handleId"] == dialog_id
                        && h["toolCallId"] == parent.tool_call_id
                        && h["state"] == "active"
                        && h["metadata"]["kind"] == "browser_dialog_pending"
                        && h["metadata"]["dispatchId"] == parent.dispatch_id
                        && h["metadata"]["input"] == *input
                        && h["metadata"]["grantId"] == grant
                })
                || !history.history.messages.iter().any(|m| {
                    m["id"] == parent.message_id
                        && m["permissionGrants"].as_array().is_some_and(|gs| {
                            gs.iter().any(|g| {
                                g["grantId"] == grant
                                    && g["toolCallId"] == parent.tool_call_id
                                    && g["granted"] == true
                            })
                        })
                })
            {
                return Err(StoreError::ExecutionBusy);
            }
            run.pending_tools.push(call.clone());
            Ok(())
        })
    }
    pub fn dispatch_conversation_tool(
        &self,
        token: &mut ConversationExecutionToken,
        call_id: &str,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, cancel, |run, _| {
            if run.phase != Phase::Active {
                return Err(StoreError::ExecutionChanged);
            }
            let call = run
                .pending_tools
                .iter_mut()
                .find(|p| p.tool_call_id == call_id)
                .ok_or(StoreError::ExecutionChanged)?;
            if call.phase != DispatchPhase::Prepared {
                return Err(StoreError::ExecutionChanged);
            }
            call.phase = DispatchPhase::Dispatching;
            Ok(())
        })
    }
    pub fn record_conversation_process(
        &self,
        token: &mut ConversationExecutionToken,
        process: &NativeOwnedProcess,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            let call = run
                .pending_tools
                .iter_mut()
                .find(|p| {
                    p.tool_call_id == process.tool_call_id && p.dispatch_id == process.dispatch_id
                })
                .ok_or(StoreError::ExecutionChanged)?;
            if call.phase != DispatchPhase::Dispatching {
                return Err(StoreError::ExecutionChanged);
            }
            if let Some(old) = &call.native_process {
                if old.handle_id != process.handle_id
                    || old.generation > process.generation
                    || old.owner != process.owner
                    || old.execution != process.execution
                {
                    return Err(StoreError::ExecutionChanged);
                }
                use peer_protocol::NativeProcessState as State;
                let same_generation = old.generation == process.generation
                    && (old == process
                        || matches!(
                            (old.state, process.state),
                            (State::NotStarted, State::Ended)
                                | (State::Starting, State::Running | State::Ended)
                                | (State::Running, State::Ended)
                        ));
                let next_generation = old.generation.checked_add(1) == Some(process.generation)
                    && run.phase == Phase::Active
                    && matches!(old.state, State::NotStarted | State::Ended)
                    && process.state == State::Starting;
                if !same_generation && !next_generation {
                    return Err(StoreError::ExecutionChanged);
                }
                if old.child.is_some() && same_generation && process.child != old.child {
                    return Err(StoreError::ExecutionChanged);
                }
            } else if run.phase != Phase::Active
                || process.state != peer_protocol::NativeProcessState::NotStarted
                || process.generation != 0
            {
                return Err(StoreError::ExecutionChanged);
            }
            call.native_process = Some(process.clone());
            update_background_shell_mirror(run, process);
            Ok(())
        })
    }
    pub fn register_conversation_handle(
        &self,
        token: &mut ConversationExecutionToken,
        handle: &Value,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            if run.phase != Phase::Active
                || handle["metadata"]["kind"] == "shell_session"
                || !run.pending_tools.iter().any(|p| {
                    p.tool_call_id == handle["toolCallId"] && p.phase == DispatchPhase::Dispatching
                })
                || run
                    .handles
                    .iter()
                    .any(|h| h["handleId"] == handle["handleId"])
            {
                return Err(StoreError::ExecutionChanged);
            }
            run.handles.push(handle.clone());
            Ok(())
        })
    }
    pub fn end_conversation_handle(
        &self,
        token: &mut ConversationExecutionToken,
        handle: &str,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            let i = run
                .handles
                .iter()
                .position(|h| h["handleId"] == handle)
                .ok_or(StoreError::ExecutionChanged)?;
            if run.handles[i]["metadata"]["kind"] == "shell_session"
                && peer_protocol::NativeShellSession::from_handle(&run.handles[i]).is_none_or(
                    |session| session.process.state != peer_protocol::NativeProcessState::Ended,
                )
            {
                return Err(StoreError::ExecutionBusy);
            }
            // Runtime calls this only after the actual owned driver has ended.
            run.handles.remove(i);
            Ok(())
        })
    }
    /// Called by the actual owned MCP transport after observing its child tuple.
    /// A late cancellation does not discard the child needed for accountability.
    pub fn record_conversation_handle_child(
        &self,
        token: &mut ConversationExecutionToken,
        handle: &str,
        child: &NativeProcessRecorder,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            if !child.complete()
                || child.boot_id != run.owner.boot_id
                || child.host_id != run.owner.host_id
                || child.acquired_at != run.owner.acquired_at
            {
                return Err(StoreError::ExecutionInvalid);
            }
            let h = run
                .handles
                .iter_mut()
                .find(|h| h["handleId"] == handle)
                .ok_or(StoreError::ExecutionChanged)?;
            let n = &mut h["metadata"]["nativeMcp"];
            let raw = serde_json::to_value(child).map_err(|_| StoreError::ExecutionInvalid)?;
            if n["role"] != "connection"
                || n["transport"] != "stdio"
                || n["ownerRecorder"] != serde_json::to_value(&run.owner).unwrap()
                || n.get("childRecorder").is_some_and(|old| old != &raw)
            {
                return Err(StoreError::ExecutionInvalid);
            }
            n["childRecorder"] = raw;
            Ok(())
        })
    }
    pub fn settle_conversation_tool(
        &self,
        token: &mut ConversationExecutionToken,
        call_id: &str,
        message_id: &str,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, history| {
            let i = run
                .pending_tools
                .iter()
                .position(|p| p.tool_call_id == call_id)
                .ok_or(StoreError::ExecutionChanged)?;
            let pending = &run.pending_tools[i];
            let message = history
                .history
                .messages
                .iter()
                .find(|m| m["id"] == message_id)
                .ok_or(StoreError::ExecutionInvalid)?;
            let segment = message["segments"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|s| s["type"] == "tool-call" && s["toolCallId"] == call_id)
                .ok_or(StoreError::ExecutionInvalid)?;
            let result = &segment["result"];
            let retired_dispatch = peer_protocol::retired_tool_dispatch(result);
            let grant = message["permissionGrants"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|g| g["toolCallId"] == call_id)
                .ok_or(StoreError::ExecutionInvalid)?;
            if message_id != pending.message_id
                || message["streamId"] != run.identity.stream_id
                || result["toolCallId"] != call_id
                || result["capabilityId"] != pending.capability_id
                || !["success", "failed", "denied", "cancelled"]
                    .contains(&result["status"].as_str().unwrap_or(""))
                || result["error"]["code"] == "execution_outcome_unknown"
                || retired_dispatch.is_some_and(|dispatch| {
                    dispatch != pending.dispatch_id
                        || pending.phase != DispatchPhase::Prepared
                        || message["recoveredPreparedIntent"]["dispatchId"] != pending.dispatch_id
                })
                || result["status"] == "success" && grant["granted"] != true
                || result["status"] == "success" && pending.phase == DispatchPhase::Prepared
                || result["evidence"]
                    .get("permissionGrantId")
                    .is_some_and(|id| !id.is_string() || id != &grant["grantId"])
                || grant
                    .get("capabilityId")
                    .is_some_and(|c| c != &pending.capability_id)
                || run.handles.iter().any(|h| {
                    if let Some(session) = peer_protocol::NativeShellSession::from_handle(h) {
                        return !shell_session::shell_result_matches(&session, call_id, result);
                    }
                    if h["toolCallId"] != call_id {
                        return false;
                    }
                    if hooks::hook_handle(h) {
                        return conversation_hook_observation(h).is_none_or(|expected| {
                            !result["evidence"]["hooks"]
                                .as_array()
                                .is_some_and(|records| records.contains(expected))
                        });
                    }
                    if let Some(process) = peer_protocol::background_shell_process(h) {
                        let mut startup = process.clone();
                        startup.state = peer_protocol::NativeProcessState::Running;
                        startup.stop_observation = None;
                        return pending.native_process.as_ref() != Some(&process)
                            || process.state != peer_protocol::NativeProcessState::Ended
                            || segment["args"]["background"] != true
                            || result["status"] != "success"
                            || serde_json::from_value::<NativeOwnedProcess>(
                                result["evidence"]["nativeProcess"].clone(),
                            )
                            .ok()
                            .as_ref()
                                != Some(&startup);
                    }
                    let n = &h["metadata"]["nativeMcp"];
                    !(pending.capability_id.starts_with("local.mcp.")
                        && h["metadata"]["kind"] == "mcp_connection"
                        && n["schemaVersion"] == 1
                        && n["role"] == "connection"
                        && n["ownerRecorder"] == serde_json::to_value(&run.owner).unwrap()
                        && n["registryRevision"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty())
                        && matches!(
                            n["transport"].as_str(),
                            Some("stdio" | "streamable_http" | "sse")
                        ))
                })
                || !peer_protocol::browser::matches_recorded_arguments(
                    &pending.capability_id,
                    &segment["args"],
                    &pending.args_digest,
                )
                || pending
                    .native_process
                    .as_ref()
                    .is_some_and(|p| p.state != peer_protocol::NativeProcessState::Ended)
            {
                return Err(StoreError::ExecutionInvalid);
            }
            if message["role"] != "assistant" {
                return Err(StoreError::ExecutionInvalid);
            }
            crate::evidence::validate_report(&crate::HostToolEvidence {
                conversation_id: &run.identity.conversation_id,
                plan_id: message["nativeGoalPlanId"].as_str(),
                stream_id: Some(&run.identity.stream_id),
                tool_name: segment["tool"]
                    .as_str()
                    .ok_or(StoreError::EvidenceInvalid)?,
                capability_id: &pending.capability_id,
                tool_call_id: call_id,
                grant,
                result,
            })?;
            shell_session::clear_settled_command(run, call_id);
            run.handles.retain(|handle| {
                handle["toolCallId"] != call_id
                    || !(hooks::hook_handle(handle)
                        || peer_protocol::background_shell_process(handle).is_some())
            });
            run.pending_tools.remove(i);
            if run.stop.is_some()
                && run.pending_tools.is_empty()
                && run.handles.is_empty()
                && run.usage_committed
            {
                run.phase = Phase::Stopped;
            }
            Ok(())
        })
        .map_err(|error| error.log_storage_error("conversation", "settle"))
    }
    pub fn stop_conversation_admission(
        &self,
        token: &mut ConversationExecutionToken,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            if run.phase != Phase::Active {
                return Err(StoreError::ExecutionChanged);
            }
            run.phase = Phase::Stopping;
            Ok(())
        })
    }
    /// Host-only observation after actual local cleanup, never decoded from UI.
    pub fn finish_conversation_execution(
        &self,
        token: &mut ConversationExecutionToken,
        observation: &ConversationStopObservation,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            if run.phase != Phase::Stopping
                || observation.owner != run.owner
                || !observation.runner_idle
                || !observation.admission_closed
                || !observation.handles_ended
                || !run.handles.is_empty()
                || run.pending_tools.iter().any(|p| {
                    p.native_process
                        .as_ref()
                        .is_some_and(|p| p.state != peer_protocol::NativeProcessState::Ended)
                })
            {
                return Err(StoreError::ExecutionBusy);
            }
            run.stop = Some(observation.clone());
            for call in &mut run.pending_tools {
                if call.phase == DispatchPhase::Dispatching {
                    call.phase = DispatchPhase::OutcomeUnknown
                }
            }
            run.phase = if run.pending_tools.is_empty() && run.usage_committed {
                Phase::Stopped
            } else {
                Phase::RecoveryRequired
            };
            Ok(())
        })
    }
    fn usage_directory(&self) -> Result<std::path::PathBuf, StoreError> {
        if self.foreground.is_some() {
            Ok(self.directory.clone())
        } else {
            self.write_directory()
        }
    }
    pub fn commit_conversation_usage(
        &self,
        token: &ConversationExecutionToken,
    ) -> Result<ConversationUsageReceipt, StoreError> {
        token.check_recovery_directory()?;
        if self.usage_directory()? != token.directory {
            return Err(StoreError::ExecutionChanged);
        }
        let (run, meta) =
            self.read_conversation_execution_and_metadata(&token.identity.conversation_id)?;
        let run = run.ok_or(StoreError::ExecutionChanged)?;
        if run.identity != token.identity
            || run.owner != token.owner
            || run.revision != token.revision
            || token
                .recovery_control
                .as_ref()
                .is_some_and(|expected| expected != &run)
            || run.phase == Phase::Active
        {
            return Err(StoreError::ExecutionChanged);
        }
        let receipt = match run.usage.clone().filter(|usage| {
            usage.billable_observation() || (usage.provider_request_count > 0 && !run.unknown_usage)
        }) {
            Some(usage) => self
                .finish_runtime_usage(&run.identity.conversation_id, &usage, &run.attribution)
                .ok(),
            None => None,
        };
        let receipt = receipt.map(|mut value| {
            if let Some(mut prior) = meta.get("lifetimeUsage").filter(|v| v.is_object()).cloned() {
                prior["usageScope"] = serde_json::json!("conversation_lifetime");
                prior["runtimeTurnCount"] = meta["runtimeTurnCount"].clone();
                value["lifetimeUsage"] = prior;
            }
            value
        });
        Ok(ConversationUsageReceipt {
            directory: token.directory.clone(),
            owner: token.owner.clone(),
            identity: run.identity,
            usage: run.usage,
            attribution: run.attribution,
            receipt,
        })
    }
    pub fn acknowledge_conversation_usage(
        &self,
        token: &mut ConversationExecutionToken,
        receipt: ConversationUsageReceipt,
        at: &str,
    ) -> Result<ConversationMetadataPublication, StoreError> {
        self.mutate_execution(token, at, None, |run, _| {
            if self.usage_directory()? != receipt.directory
                || run.owner != receipt.owner
                || run.identity != receipt.identity
                || run.usage != receipt.usage
                || run.attribution != receipt.attribution
                || run.phase == Phase::Active
            {
                return Err(StoreError::UsageConflict);
            }
            run.usage_committed = true;
            if run.stop.is_some() && run.pending_tools.is_empty() && run.handles.is_empty() {
                run.phase = Phase::Stopped
            }
            Ok(())
        })
    }
}
fn update_background_shell_mirror(run: &mut ConversationExecution, process: &NativeOwnedProcess) {
    if let Some(handle) = run.handles.iter_mut().find(|h| {
        h["metadata"]["kind"] == "shell_background"
            && h["handleId"] == process.handle_id
            && h["toolCallId"] == process.tool_call_id
    }) {
        *handle = background_shell_handle(process);
    }
}

#[cfg(test)]
mod evidence_concurrency;
