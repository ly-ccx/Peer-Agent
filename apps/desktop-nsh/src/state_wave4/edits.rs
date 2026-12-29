//! Admission and publication fences live in the same critical section as
//! RuntimeSnapshot. No settings or model documents are cached here.
use super::*;
use crate::rpc::directory::{Catalog, Reading};
use peer_contract::{
    params::{ApplyPreferencesParams, PreferenceAction, PreferenceChange},
    responses::{PreferenceView, ProviderConditions},
};
use peer_core_rpc::{ConnectionState, LocalCoreError};
use std::collections::BTreeMap;
pub type Revisions = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Source {
    pub client: u64,
    pub connection: u64,
    pub generation: u64,
    pub attachment: u64,
}
impl Source {
    pub fn of(rpc: &PeerRpcClient, s: &RuntimeSnapshot) -> Self {
        let connection = match rpc.state() {
            ConnectionState::Connected { generation, .. } => generation,
            _ => 0,
        };
        Self {
            client: rpc.instance(),
            connection,
            generation: s.generation,
            attachment: s.edits.source.attachment,
        }
    }
    pub fn valid(self, rpc: &PeerRpcClient, s: &RuntimeSnapshot) -> bool {
        self.connection != 0 && s.connected && self == s.edits.source && self == Self::of(rpc, s)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// Proven uncommitted on Core due to local/transport backpressure while the
    /// exact same live source and field revisions remain valid.
    TransientNotWritten,
    /// Rejected due to invalid input/parameter; resending the same value is invalid.
    InvalidInput,
    /// Rejected due to PREFERENCE_CONFLICT or source change; user must re-select on fresh baseline.
    Conflict,
    /// Old Core or missing conditional-edit capability (-32601 / empty expected).
    Unsupported,
    /// Rejected due to CODE_UNAUTHORIZED (-32005); writes disallowed until auth is restored.
    Unauthorized,
    /// Sent-unconfirmed, timeout, disconnect, receipt mismatch, or server error; outcome unknown.
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreferenceCapability {
    /// No authoritative `settings.readForEdit` result yet on this source.
    #[default]
    Unknown,
    /// Core responded to `settings.readForEdit` with conditional field revisions.
    Conditional,
    /// Core returned `-32601` for `settings.readForEdit` (or `settings.applyChanges`)
    /// and fell back to legacy `settings.get`.
    LegacyUnsupported,
    /// Core returned `-32005` (`CODE_UNAUTHORIZED`) on preference read or write.
    Unauthorized,
    /// Latest `settings.readForEdit` failed (timeout/transport/server error); refresh required.
    ReadFailed,
}

impl PreferenceCapability {
    /// Returns `true` ONLY when the current source has confirmed conditional
    /// preference edit capability. Shared across retry visibility and write admission.
    pub const fn allows_conditional_write(self) -> bool {
        matches!(self, Self::Conditional)
    }
}

fn preference_capability_gate(
    zh: bool,
    capability: PreferenceCapability,
) -> Result<(), PreferenceError> {
    match capability {
        PreferenceCapability::Conditional => Ok(()),
        PreferenceCapability::Unauthorized => Err(PreferenceError {
            kind: FailureKind::Unauthorized,
            message: if zh {
                "当前未获得授权，修改未提交。恢复授权后再试。".to_owned()
            } else {
                "Authorization required. Changes were not saved.".to_owned()
            },
            retry: None,
        }),
        PreferenceCapability::LegacyUnsupported => Err(PreferenceError {
            kind: FailureKind::Unsupported,
            message: if zh {
                "请更新服务后保存，输入已保留。".to_owned()
            } else {
                "Update Core to save. Your input was kept.".to_owned()
            },
            retry: None,
        }),
        PreferenceCapability::ReadFailed | PreferenceCapability::Unknown => Err(PreferenceError {
            kind: FailureKind::Unknown,
            message: if zh {
                "无法确认设置，请检查偏好值或版本".to_owned()
            } else {
                "Could not verify preferences or version".to_owned()
            },
            retry: None,
        }),
    }
}

fn revoke_preference_writers(s: &mut RuntimeSnapshot) {
    s.edits.revisions.clear();
    s.edits.last_writer.clear();
    s.edits.queued_writer.clear();
    if let Some(failure) = s.edits.preference_failure.as_mut() {
        failure.retry = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedDomain {
    Preferences,
    Providers,
    Other,
}

#[derive(Debug, Clone)]
pub struct PreferenceRead {
    pub view: PreferenceView,
    pub legacy_unsupported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceFailure {
    pub op: u64,
    pub kind: FailureKind,
    pub source: Source,
    pub fields: Vec<String>,
    pub message: String,
    pub retry: Option<Box<Intent>>,
}

impl PreferenceFailure {
    /// Returns `true` ONLY when this failure is proven uncommitted, still on the
    /// exact same live source with confirmed Conditional capability, every original
    /// field's current confirmed revision still matches its original expected
    /// revision, and no newer write has been queued or confirmed on any of those
    /// fields. Does not allocate an `Intent` operation ID or consume `retry`.
    pub fn can_retry(&self, s: &RuntimeSnapshot) -> bool {
        if self.kind != FailureKind::TransientNotWritten || !s.connected {
            return false;
        }
        if self.source.connection == 0 || self.source != s.edits.source {
            return false;
        }
        if preference_capability_gate(false, s.edits.preference_capability).is_err() {
            return false;
        }
        let Some(intent) = self.retry.as_deref() else {
            return false;
        };
        if intent.changes.is_empty() || intent.auto_curate.is_some() || intent.learn.is_some() {
            return false;
        }
        intent.changes.iter().all(|c| {
            !c.expected.is_empty()
                && s.edits.revisions.get(&c.field) == Some(&c.expected)
                && s.edits
                    .last_writer
                    .get(&c.field)
                    .is_none_or(|(op, _)| *op < self.op)
                && s.edits
                    .queued_writer
                    .get(&c.field)
                    .is_none_or(|op| *op <= self.op)
        })
    }

    /// Permits at most one explicit safe retry ONLY when [`Self::can_retry`] holds.
    pub fn retry_intent(&self, s: &RuntimeSnapshot) -> Option<Intent> {
        if !self.can_retry(s) {
            return None;
        }
        let intent = self.retry.as_deref()?;
        let mut next = Intent::new(self.source);
        next.changes = intent.changes.clone();
        Some(next)
    }
}

/// Atomically re-validates the rendered failure identity `(expected_source, expected_op)`
/// inside the snapshot lock, consumes the single-use `retry` payload once so double-clicks,
/// click-time refreshes, or replaced failures can never send a duplicate or unintended write,
/// allocates one fresh `Intent`, and registers it on the unified per-field queue sequence.
pub fn take_retry_intent(
    s: &mut RuntimeSnapshot,
    expected_source: Source,
    expected_op: u64,
) -> Option<Intent> {
    let matches_and_valid = s
        .edits
        .preference_failure
        .as_ref()
        .is_some_and(|f| f.source == expected_source && f.op == expected_op && f.can_retry(s));
    if !matches_and_valid {
        return None;
    }
    let stored = s
        .edits
        .preference_failure
        .as_mut()
        .and_then(|f| f.retry.take())?;
    let mut next = Intent::new(expected_source);
    next.changes = stored.changes;
    register_intent(s, &mut next);
    Some(next)
}

fn validate_memory_settings_revision(
    record: &peer_contract::responses::MemoryList,
    zh: bool,
) -> Result<&str, PreferenceError> {
    let invalid = || {
        if zh {
            "无法确认设置，请检查偏好值或版本".to_owned()
        } else {
            "Could not verify preferences or version".to_owned()
        }
    };
    if !record.ok {
        return Err(PreferenceError {
            kind: FailureKind::Unknown,
            message: invalid(),
            retry: None,
        });
    }
    let Some(policy) = record.policy.as_ref() else {
        return Err(PreferenceError {
            kind: FailureKind::Unsupported,
            message: invalid(),
            retry: None,
        });
    };
    let Some(revision) = policy.settings_revision.as_deref() else {
        return Err(PreferenceError {
            kind: FailureKind::Unsupported,
            message: invalid(),
            retry: None,
        });
    };
    let trimmed = revision.trim();
    if trimmed.is_empty() || trimmed == "unavailable" {
        return Err(PreferenceError {
            kind: FailureKind::Unknown,
            message: invalid(),
            retry: None,
        });
    }
    // `policy_epoch: None` is an omitted optional extension on valid older Cores (allowed).
    // `policy_epoch: Some(0)` is Core's explicit closed/unknown-scope/un-gated sentinel.
    if policy.policy_epoch == Some(0) {
        return Err(PreferenceError {
            kind: FailureKind::Unknown,
            message: invalid(),
            retry: None,
        });
    }
    if policy.reason_codes.as_deref().is_some_and(|codes| {
        codes.iter().any(|code| {
            matches!(
                code.as_str(),
                "invalid_memory_settings" | "invalid_memory_scope" | "memory_policy_unavailable"
            )
        })
    }) {
        return Err(PreferenceError {
            kind: FailureKind::Unknown,
            message: invalid(),
            retry: None,
        });
    }
    Ok(trimmed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceError {
    pub kind: FailureKind,
    pub message: String,
    pub retry: Option<Box<Intent>>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Publication {
    pub source: Source,
    pub preferences: u64,
    // Consecutive completed reads can be compared. An overtaken read leaves
    // a gap, even if the latest values hash to the same leaf revisions.
    preference_read_pending: bool,
    pub directory: u64,
    pub revisions: Revisions,
    pub preference_capability: PreferenceCapability,
    pub last_read_error: Option<String>,
    pub conditions: BTreeMap<String, ProviderConditions>,
    pub providers: provider_save::Writes,
    pub catalog: Option<Arc<Catalog>>,
    pub uncertain: bool,
    pub routing_revision: String,
    pub confirmed: u64,
    pub settled: u64,
    pub failed: BTreeMap<String, u64>,
    pub last_writer: BTreeMap<String, (u64, String)>,
    pub queued_writer: BTreeMap<String, u64>,
    pub preference_failure: Option<PreferenceFailure>,
    pub provider_error: Option<String>,
    pub saved_domain: Option<SavedDomain>,
    pub probe: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct Read {
    pub source: Source,
    pub directory: u64,
    pub preferences: u64,
}
impl Read {
    pub fn issue(rpc: &PeerRpcClient, bridge: &RuntimeBridge, dir: bool, prefs: bool) -> Self {
        let mut ticket = Self {
            source: Source::default(),
            directory: 0,
            preferences: 0,
        };
        bridge.update_snapshot(|s| {
            let mut source = Source::of(rpc, s);
            if source.connection == 0 || !s.connected || !bridge.current_reader(rpc) {
                return;
            }
            if s.edits.source != source {
                let same_client =
                    s.edits.source.client != 0 && s.edits.source.client == source.client;
                let preserved_settled = if same_client { s.edits.settled } else { 0 };
                let preserved_failure =
                    if same_client && s.edits.owns_command_error(s.command_error.as_deref()) {
                        s.edits.preference_failure.clone().map(|mut f| {
                            f.retry = None;
                            f
                        })
                    } else {
                        None
                    };
                // Zero is unbound on the negotiated queue wire. Assign the
                // first live attachment here, never when serializing a click.
                // A -> B -> A can reuse both client and transport generation.
                if cfg!(any(feature = "local-acceptance", feature = "local-daily")) || s.edits.source.client != 0 {
                    source.attachment += 1;
                }
                if s.edits.source.client != 0 {
                    s.providers.clear();
                    s.runtime_catalog = Default::default();
                    s.runtime_directory = Default::default();
                    s.model_routing = Default::default();
                    if !same_client {
                        s.settings_state = Default::default();
                        s.appearance_seq = 0;
                        s.command_error = None;
                    } else if s.edits.owns_provider_error(s.command_error.as_deref()) {
                        s.command_error = None;
                    }
                    if let Ok(mut v) = bridge.last_probe.lock() {
                        *v = None;
                    }
                    if let Ok(mut v) = bridge.settings_loaded.lock() {
                        *v = None;
                    }
                    s.model_feedback.clear();
                    s.settings_domain_errors.clear();
                    s.settings_saved = None;
                }
                s.probing_instance = None;
                s.edits = Publication {
                    source,
                    preferences: s.edits.preferences + 1,
                    directory: s.edits.directory + 1,
                    settled: preserved_settled,
                    preference_failure: preserved_failure,
                    probe: s.edits.probe + 1,
                    ..Default::default()
                };
            }
            if dir {
                s.model_feedback.retain(|_, v| v["busy"] != true);
                s.edits.directory += 1;
            }
            if prefs {
                if s.edits.preference_read_pending {
                    s.edits.last_writer.clear();
                    if let Some(failure) = s.edits.preference_failure.as_mut() {
                        failure.retry = None;
                    }
                }
                s.edits.preference_read_pending = true;
                s.edits.preferences += 1;
            }
            ticket = Self {
                source,
                directory: s.edits.directory,
                preferences: s.edits.preferences,
            };
        });
        ticket
    }
    pub fn directory(self, rpc: &PeerRpcClient, s: &RuntimeSnapshot) -> bool {
        self.source.valid(rpc, s) && self.directory == s.edits.directory
    }
    pub fn preferences(self, rpc: &PeerRpcClient, s: &RuntimeSnapshot) -> bool {
        self.source.valid(rpc, s) && self.preferences == s.edits.preferences
    }
}

pub fn unsupported(e: &LocalCoreError) -> bool {
    matches!(e,LocalCoreError::Rpc(err) if err.code == -32601)
}
pub async fn read_with_capability(rpc: &PeerRpcClient) -> Result<PreferenceRead, LocalCoreError> {
    match rpc
        .call::<peer_contract::registry::ReadPreferences>(&peer_contract::wire::Empty {})
        .await
    {
        Ok(view) => Ok(PreferenceRead {
            legacy_unsupported: view.revisions.is_empty(),
            view,
        }),
        Err(e) if unsupported(&e) => Ok(PreferenceRead {
            view: PreferenceView {
                settings: rpc.get_settings_raw().await?,
                revisions: Default::default(),
            },
            legacy_unsupported: true,
        }),
        Err(e) => Err(e),
    }
}
pub async fn read(rpc: &PeerRpcClient) -> Result<PreferenceView, LocalCoreError> {
    read_with_capability(rpc).await.map(|r| r.view)
}
pub fn publish(s: &mut RuntimeSnapshot, view: &PreferenceView) {
    s.edits.preference_read_pending = false;
    s.edits.revisions.clone_from(&view.revisions);
    s.edits.last_read_error = None;
    s.edits.preference_capability = if view.revisions.is_empty() {
        revoke_preference_writers(s);
        PreferenceCapability::LegacyUnsupported
    } else {
        s.edits
            .last_writer
            .retain(|field, (_, rev)| view.revisions.get(field) == Some(rev));
        if let Some(failure) = s.edits.preference_failure.as_mut()
            && failure.retry.as_deref().is_some_and(|intent| {
                intent
                    .changes
                    .iter()
                    .any(|c| view.revisions.get(&c.field) != Some(&c.expected))
            })
        {
            failure.retry = None;
        }
        PreferenceCapability::Conditional
    };
    // Reset optional presentation values before projecting this document.
    let mut next = FullSettingsState {
        global_rules_revision: s.settings_state.global_rules_revision.clone(),
        memory_markdown_dir: s.settings_state.memory_markdown_dir.clone(),
        memory_auto_organize: s.settings_state.memory_auto_organize,
        memory_preference_learning: s.settings_state.memory_preference_learning,
        ..Default::default()
    };
    apply_settings_json(&mut next, Some(&view.settings), None);
    if view.settings.locale.is_none() {
        next.locale = s.locale.clone();
    }
    s.settings_state = next;
    s.locale = s.settings_state.locale.clone();
    if let Some(key) = view.settings.emergency_stop_hotkey.as_ref() {
        s.security_state.emergency_stop_hotkey.clone_from(key);
    }
}
pub fn publish_read_result(
    s: &mut RuntimeSnapshot,
    result: &Result<PreferenceRead, LocalCoreError>,
) {
    s.edits.preference_read_pending = false;
    match result {
        Ok(read) => {
            publish(s, &read.view);
            s.edits.last_read_error = None;
            if read.legacy_unsupported || s.edits.revisions.is_empty() {
                revoke_preference_writers(s);
                s.edits.preference_capability = PreferenceCapability::LegacyUnsupported;
            } else {
                s.edits.preference_capability = PreferenceCapability::Conditional;
            }
        }
        Err(err @ LocalCoreError::Rpc(e)) if e.code == peer_contract::errors::CODE_UNAUTHORIZED => {
            revoke_preference_writers(s);
            s.edits.last_read_error = Some(err.to_string());
            s.edits.preference_capability = PreferenceCapability::Unauthorized;
        }
        Err(err) => {
            revoke_preference_writers(s);
            s.edits.last_read_error = Some(err.to_string());
            if s.edits.preference_capability != PreferenceCapability::Unauthorized {
                s.edits.preference_capability = PreferenceCapability::ReadFailed;
            }
        }
    }
}
pub async fn refresh(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    let ticket = Read::issue(rpc, bridge, false, true);
    if !ticket.preferences(rpc, &bridge.snapshot()) {
        return;
    }
    let result = read_with_capability(rpc).await;
    bridge.update_snapshot(|s| {
        if ticket.preferences(rpc, s) {
            publish_read_result(s, &result);
            if result.is_ok() {
                s.settings_domain_errors.remove("settings");
            } else {
                s.settings_domain_errors.insert(
                    "settings".into(),
                    if s.locale.starts_with("zh") {
                        "无法核对设置"
                    } else {
                        "Could not verify preferences"
                    }
                    .into(),
                );
            }
        }
    });
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Intent {
    pub source: Source,
    pub operation: u64,
    pub predecessors: BTreeMap<String, u64>,
    pub changes: Vec<PreferenceChange>,
    pub auto_curate: Option<bool>,
    pub learn: Option<bool>,
}
impl Intent {
    pub fn new(source: Source) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            source,
            operation: SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),

            ..Default::default()
        }
    }
    pub fn push(&mut self, rev: &Revisions, field: &str, v: Value) {
        let expected = rev
            .get(field)
            .or_else(|| {
                rev.get("shortcuts.*")
                    .filter(|_| field.starts_with("shortcuts."))
            })
            .cloned()
            .unwrap_or_default();
        self.changes.push(PreferenceChange {
            field: field.into(),
            expected,
            change: PreferenceAction::Set(serde_json::from_value(v).expect("typed edit")),
        });
    }
    pub fn capture(
        next: &FullSettingsState,
        source: Source,
        rev: &Revisions,
        _previous: &BTreeMap<String, u64>,
    ) -> Self {
        let mut intent = Self::new(source);
        for field in &next.modified {
            let value = match field.as_str() {
                "appearance.mode" => json!(match next.appearance_mode {
                    SettingsAppearanceMode::Dark => "dark",
                    SettingsAppearanceMode::Light => "light",
                    SettingsAppearanceMode::System => "system",
                }),
                "appearance.diffStyle" => json!(next.diff_style.as_api_str()),
                "appearance.chatAmbientStyle" => {
                    json!(crate::ui::ambient::STYLES[next.chat_ambient_style])
                }
                "appearance.chatAmbientFlow" => json!(next.chat_ambient_flow),
                "appearance.glassOpacity" => json!(next.glass_opacity),
                "appearance.bodyFontSize" => json!(next.body_font_size),
                "appearance.codeFontSize" => json!(next.code_font_size),
                "git.branchPrefix" => json!(next.git_branch_prefix),
                "git.defaultWorktreeBase" => json!(next.default_worktree_base),
                "systemInstructions" => json!(next.system_instructions),
                "replyLanguage" => json!(next.reply_language),
                "autoCurate" => {
                    intent.auto_curate = Some(next.memory_auto_organize);
                    continue;
                }
                "learn" => {
                    intent.learn = Some(next.memory_preference_learning);
                    continue;
                }
                key => {
                    if let Some(binding) = next.shortcuts.iter().find(|b| b.id == key) {
                        let name = if key == "computer_use_emergency_stop" {
                            "emergencyStopHotkey".to_owned()
                        } else {
                            format!("shortcuts.{key}")
                        };
                        intent.push(rev, &name, json!(binding.accelerator));
                    }
                    continue;
                }
            };
            intent.push(rev, field, value);
        }
        intent
    }
    pub fn keys(&self) -> Vec<String> {
        self.changes
            .iter()
            .map(|v| v.field.clone())
            .chain(self.auto_curate.map(|_| "autoCurate".to_owned()))
            .chain(self.learn.map(|_| "learn".to_owned()))
            .collect()
    }
}
/// Registers an outgoing preference intent into the single per-field queue sequence
/// so Settings edits and shortcut theme toggles share one authoritative predecessor chain.
///
/// Parallel caller-side predecessor maps are never trusted: each field's predecessor is
/// derived solely from the live same-source `queued_writer` (or confirmed `last_writer`
/// whose revision still equals this edit's original `expected` editing basis), and ONLY
/// when `edit.operation` is strictly newer than existing writers and its editing basis
/// matches the current confirmed field revision.
pub fn register_intent(s: &mut RuntimeSnapshot, edit: &mut Intent) {
    if !s.connected || s.edits.source.connection == 0 || edit.source != s.edits.source {
        edit.predecessors.clear();
        return;
    }
    for change in &edit.changes {
        let key = &change.field;
        if s.edits.queued_writer.get(key) == Some(&edit.operation) {
            continue;
        }
        edit.predecessors.remove(key);
        if change.expected.is_empty() {
            continue;
        }
        if s.edits
            .queued_writer
            .get(key)
            .is_some_and(|op| edit.operation <= *op)
            || s.edits
                .last_writer
                .get(key)
                .is_some_and(|(op, _)| edit.operation <= *op)
        {
            continue;
        }
        if s.edits.revisions.get(key) != Some(&change.expected) {
            continue;
        }
        if let Some(prev) = s.edits.queued_writer.get(key).copied().or_else(|| {
            s.edits
                .last_writer
                .get(key)
                .filter(|(_, rev)| rev == &change.expected)
                .map(|(op, _)| *op)
        }) && prev < edit.operation
        {
            edit.predecessors.insert(key.clone(), prev);
        }
        s.edits.queued_writer.insert(key.clone(), edit.operation);
    }
    for key in edit
        .auto_curate
        .map(|_| "autoCurate")
        .into_iter()
        .chain(edit.learn.map(|_| "learn"))
    {
        if s.edits.queued_writer.get(key) == Some(&edit.operation) {
            continue;
        }
        edit.predecessors.remove(key);
        if s.edits
            .queued_writer
            .get(key)
            .is_some_and(|op| edit.operation <= *op)
        {
            continue;
        }
        if let Some(prev) = s.edits.queued_writer.get(key).copied()
            && prev < edit.operation
        {
            edit.predecessors.insert(key.to_owned(), prev);
        }
        s.edits.queued_writer.insert(key.to_owned(), edit.operation);
    }
}

/// Builds a chained `appearance.mode` intent on the unified preference sequence.
pub fn theme_intent(s: &mut RuntimeSnapshot, mode: SettingsAppearanceMode) -> Intent {
    let mut edit = Intent::new(s.edits.source);
    let value = match mode {
        SettingsAppearanceMode::Dark => "dark",
        SettingsAppearanceMode::Light => "light",
        SettingsAppearanceMode::System => "system",
    };
    edit.push(&s.edits.revisions, "appearance.mode", json!(value));
    register_intent(s, &mut edit);
    edit
}

/// Clears already-settled preference failures and transient save feedback when
/// a Settings mount closes without cancelling or discarding in-flight writes or
/// unrelated domain errors.
pub fn clear_abandoned_failures(s: &mut RuntimeSnapshot) {
    let settled = s.edits.settled;
    s.edits.failed.retain(|_, op| *op > settled);
    if let Some(failure) = &s.edits.preference_failure
        && failure.op <= settled
    {
        if s.edits.owns_command_error(s.command_error.as_deref()) {
            s.command_error = s.edits.provider_error.clone();
        }
        s.edits.preference_failure = None;
    }
    s.settings_saved = None;
    s.edits.saved_domain = None;
}

impl Publication {
    pub fn owns_command_error(&self, command_error: Option<&str>) -> bool {
        self.preference_failure
            .as_ref()
            .is_some_and(|f| command_error == Some(f.message.as_str()))
    }

    pub fn has_unresolved_preference_error(&self, command_error: Option<&str>) -> bool {
        !self.failed.is_empty() || self.owns_command_error(command_error)
    }

    pub fn owns_provider_error(&self, command_error: Option<&str>) -> bool {
        self.provider_error
            .as_deref()
            .is_some_and(|msg| command_error == Some(msg))
    }

    pub fn settle(&mut self, op: u64, keys: Vec<String>, ok: bool) {
        for key in &keys {
            if self.queued_writer.get(key) == Some(&op) {
                self.queued_writer.remove(key);
            }
            if ok {
                self.failed.remove(key);
            } else if self
                .last_writer
                .get(key)
                .is_none_or(|(writer, _)| *writer != op)
            {
                self.failed.insert(key.clone(), op);
            }
        }
        if ok
            && let Some(failure) = self.preference_failure.as_mut()
            && failure.op < op
        {
            failure.fields.retain(|f| !keys.contains(f));
            if failure
                .retry
                .as_deref()
                .is_some_and(|intent| intent.changes.iter().any(|c| keys.contains(&c.field)))
            {
                failure.retry = None;
            }
        }
        self.settled = self.settled.max(op);
        if ok {
            self.confirmed = self.confirmed.max(op);
        }
    }
}
pub async fn write(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    mut edit: Intent,
    seq: u64,
) -> Result<(), PreferenceError> {
    let zh = bridge.snapshot().locale.starts_with("zh");
    let invalid = || {
        if zh {
            "无法确认设置，请检查偏好值或版本".to_owned()
        } else {
            "Could not verify preferences or version".to_owned()
        }
    };
    let disconnected_msg = || {
        if zh {
            "连接已断开，此次修改未发出，请重连后重新选择。".to_owned()
        } else {
            "Disconnected. This change was not sent; reconnect and select again.".to_owned()
        }
    };
    let unknown_msg = || {
        if zh {
            "保存结果未知，请刷新核对。".to_owned()
        } else {
            "Save outcome unknown. Refresh to verify.".to_owned()
        }
    };
    let unconfirmed_msg = || {
        if zh {
            "保存结果未确认，请刷新核对。".to_owned()
        } else {
            "Save result unconfirmed. Refresh to verify.".to_owned()
        }
    };
    let unauthorized_msg = || {
        if zh {
            "当前未获得授权，修改未提交。恢复授权后再试。".to_owned()
        } else {
            "Authorization required. Changes were not saved.".to_owned()
        }
    };
    let unsupported_msg = || {
        if zh {
            "请更新服务后保存，输入已保留。".to_owned()
        } else {
            "Update Core to save. Your input was kept.".to_owned()
        }
    };
    let fail = |kind: FailureKind, message: String, retry: Option<Intent>| PreferenceError {
        kind,
        message,
        retry: retry.map(Box::new),
    };
    let explain = |e: LocalCoreError| crate::state::delivery::error(&e, zh);
    let map_mem_err = |e: LocalCoreError| match &e {
        LocalCoreError::Rpc(err) if err.code == peer_contract::errors::CODE_UNAUTHORIZED => {
            fail(FailureKind::Unauthorized, unauthorized_msg(), None)
        }
        LocalCoreError::Rpc(err) if err.code == -32601 => {
            fail(FailureKind::Unsupported, unsupported_msg(), None)
        }
        LocalCoreError::Rpc(err) if matches!(err.code, -32602 | -32600) => {
            fail(FailureKind::InvalidInput, explain(e), None)
        }
        _ => fail(FailureKind::Unknown, explain(e), None),
    };
    let has_changes = !edit.changes.is_empty();
    let has_memory = edit.auto_curate.is_some() || edit.learn.is_some();
    if !has_changes && !has_memory {
        let state = bridge.snapshot();
        if !edit.source.valid(rpc, &state) {
            if !state.connected || edit.source.connection == 0 {
                return Err(fail(FailureKind::Unknown, disconnected_msg(), None));
            }
            return Err(fail(FailureKind::Conflict, invalid(), None));
        }
        return Err(fail(FailureKind::InvalidInput, invalid(), None));
    }
    if has_changes {
        // Mixed preference + memory intent: verify preference capability and memory
        // workspace/policy readability BEFORE admitting `settings.applyChanges`, so
        // deterministic memory refusal/unavailability never leaves a partial preference write.
        if has_memory {
            let pre_ws = {
                let live = bridge.snapshot();
                if !edit.source.valid(rpc, &live) {
                    if !live.connected || edit.source.connection == 0 {
                        return Err(fail(FailureKind::Unknown, disconnected_msg(), None));
                    }
                    return Err(fail(FailureKind::Conflict, invalid(), None));
                }
                preference_capability_gate(zh, live.edits.preference_capability)?;
                if edit.changes.iter().any(|c| c.expected.is_empty()) {
                    return Err(fail(FailureKind::Unknown, invalid(), None));
                }
                live.bots
                    .iter()
                    .find(|b| b.is_global())
                    .or_else(|| live.bots.first())
                    .ok_or_else(|| fail(FailureKind::InvalidInput, invalid(), None))?
                    .workspace_id
                    .clone()
            };
            let pre_record = rpc
                .project_memory_list(&pre_ws)
                .await
                .map_err(&map_mem_err)?;
            let _ = validate_memory_settings_revision(&pre_record, zh)?;
        }
        // Perform source, capability, editing-basis, predecessor-chain, validation, and
        // ticket registration atomically inside the single snapshot lock (I/O stays outside).
        let mut issued = None;
        let mut admission_err = None;
        bridge.update_snapshot(|s| {
            if !edit.source.valid(rpc, s) {
                admission_err = Some(if !s.connected || edit.source.connection == 0 {
                    fail(FailureKind::Unknown, disconnected_msg(), None)
                } else {
                    fail(FailureKind::Conflict, invalid(), None)
                });
                return;
            }
            if let Err(err) = preference_capability_gate(zh, s.edits.preference_capability) {
                admission_err = Some(err);
                return;
            }
            if has_memory
                && s.bots
                    .iter()
                    .find(|b| b.is_global())
                    .or_else(|| s.bots.first())
                    .is_none()
            {
                admission_err = Some(fail(FailureKind::InvalidInput, invalid(), None));
                return;
            }
            for change in &mut edit.changes {
                if change.expected.is_empty() {
                    admission_err = Some(fail(FailureKind::Unknown, invalid(), None));
                    return;
                }
                if s.edits
                    .last_writer
                    .get(&change.field)
                    .is_some_and(|(op, _)| *op == edit.operation)
                {
                    admission_err = Some(fail(FailureKind::Conflict, invalid(), None));
                    return;
                }
                if let Some((op, revision)) = s.edits.last_writer.get(&change.field)
                    && edit.predecessors.get(&change.field) == Some(op)
                    && *op < edit.operation
                    && !revision.is_empty()
                    && s.edits.revisions.get(&change.field) == Some(revision)
                {
                    change.expected.clone_from(revision);
                }
                if change.field == "emergencyStopHotkey" {
                    let PreferenceAction::Set(peer_contract::params::AppearancePreference::Text(
                        key,
                    )) = &change.change
                    else {
                        admission_err = Some(fail(FailureKind::InvalidInput, invalid(), None));
                        return;
                    };
                    if crate::platform::hotkeys::normalize_nsh_accelerator(
                        key,
                        cfg!(target_os = "macos"),
                    )
                    .is_err()
                    {
                        admission_err = Some(fail(FailureKind::InvalidInput, invalid(), None));
                        return;
                    }
                }
            }
            s.edits.preferences += 1;
            issued = Some(s.edits.preferences);
            s.settings_saved = None;
        });
        if let Some(err) = admission_err {
            return Err(err);
        }
        let issued = issued.ok_or_else(|| fail(FailureKind::Unknown, disconnected_msg(), None))?;
        let retry_snapshot = edit.clone();
        let request = ApplyPreferencesParams {
            operation: edit.operation.to_string(),
            changes: edit.changes,
        };
        let result = rpc
            .call::<peer_contract::registry::ApplyPreferences>(&request)
            .await;
        if !edit.source.valid(rpc, &bridge.snapshot()) {
            return Err(fail(FailureKind::Unknown, unknown_msg(), None));
        }
        let receipt = match result {
            Ok(v) => v,
            Err(LocalCoreError::Rpc(e)) if e.message.contains("PREFERENCE_CONFLICT") => {
                refresh(rpc, bridge).await;
                return Err(fail(
                    FailureKind::Conflict,
                    if zh {
                        "这项设置已在别处更改，你的输入已保留。".to_owned()
                    } else {
                        "This setting changed elsewhere. Your input was kept.".to_owned()
                    },
                    None,
                ));
            }
            Err(LocalCoreError::Rpc(e)) if e.code == peer_contract::errors::CODE_UNAUTHORIZED => {
                // Unauthorized rejection is distinct from Unknown: revoke write revisions
                // until authorization is restored and re-verified by a fresh authorized read.
                bridge.update_snapshot(|s| {
                    if edit.source.valid(rpc, s) {
                        revoke_preference_writers(s);
                        s.edits.preference_capability = PreferenceCapability::Unauthorized;
                    }
                });
                return Err(fail(FailureKind::Unauthorized, unauthorized_msg(), None));
            }
            Err(LocalCoreError::Rpc(e)) if e.code == -32601 => {
                bridge.update_snapshot(|s| {
                    if edit.source.valid(rpc, s) {
                        revoke_preference_writers(s);
                        s.edits.preference_capability = PreferenceCapability::LegacyUnsupported;
                    }
                });
                return Err(fail(FailureKind::Unsupported, unsupported_msg(), None));
            }
            Err(LocalCoreError::Rpc(e)) if matches!(e.code, -32602 | -32600) => {
                return Err(fail(
                    FailureKind::InvalidInput,
                    explain(LocalCoreError::Rpc(e)),
                    None,
                ));
            }
            Err(LocalCoreError::Backpressure { .. }) => {
                let retry = (!has_memory).then_some(retry_snapshot);
                return Err(fail(
                    FailureKind::TransientNotWritten,
                    if zh {
                        "本地服务正忙，修改尚未提交，可点击重试。".to_owned()
                    } else {
                        "Local service is busy. Changes were not submitted; you can retry."
                            .to_owned()
                    },
                    retry,
                ));
            }
            Err(_) => {
                refresh(rpc, bridge).await;
                return Err(fail(FailureKind::Unknown, unknown_msg(), None));
            }
        };
        let confirmed_json = serde_json::to_value(&receipt.confirmed.settings)
            .map_err(|_| fail(FailureKind::Unknown, unconfirmed_msg(), None))?;
        if request.changes.iter().any(|change| {
            let actual = change.field.split_once('.').map_or_else(
                || confirmed_json.get(&change.field),
                |(k, f)| confirmed_json.get(k).and_then(|v| v.get(f)),
            );
            match &change.change {
                PreferenceAction::Set(value) => actual != serde_json::to_value(value).ok().as_ref(),
                PreferenceAction::Reset => actual.is_some_and(|v| !v.is_null()),
            }
        }) || receipt.operation != request.operation
            || !receipt
                .fields
                .iter()
                .eq(request.changes.iter().map(|c| &c.field))
            || receipt.fields.iter().any(|k| {
                !receipt
                    .confirmed
                    .revisions
                    .get(k)
                    .is_some_and(|r| !r.is_empty())
            })
        {
            refresh(rpc, bridge).await;
            return Err(fail(FailureKind::Unknown, unconfirmed_msg(), None));
        }
        // A notification can race the reply. Keep the newer projection and
        // reconcile once if it did not observe this operation's leaves.
        // Never record `last_writer` until reconciliation confirms the leaves.
        let mut accepted = false;
        let mut reconcile = false;
        bridge.update_snapshot(|s| {
            if edit.source.valid(rpc, s) {
                accepted = true;
                if issued == s.edits.preferences {
                    s.edits.preferences += 1;
                    publish(s, &receipt.confirmed);
                } else {
                    reconcile = !s.edits.preference_capability.allows_conditional_write()
                        || receipt.fields.iter().any(|k| {
                            s.edits.revisions.get(k) != receipt.confirmed.revisions.get(k)
                        });
                }
                if !reconcile {
                    for field in &receipt.fields {
                        if s.edits
                            .last_writer
                            .get(field)
                            .is_none_or(|(prev_op, _)| *prev_op <= edit.operation)
                        {
                            s.edits.last_writer.insert(
                                field.clone(),
                                (
                                    edit.operation,
                                    receipt.confirmed.revisions[field.as_str()].clone(),
                                ),
                            );
                        }
                        if field == "appearance.mode" {
                            s.appearance_seq = s.appearance_seq.max(seq);
                        }
                    }
                }
            }
        });
        if !accepted {
            return Err(fail(FailureKind::Unknown, unknown_msg(), None));
        }
        if reconcile {
            refresh(rpc, bridge).await;
            let mut reconciled = false;
            bridge.update_snapshot(|s| {
                if edit.source.valid(rpc, s)
                    && s.edits.preference_capability.allows_conditional_write()
                    && request.changes.iter().all(|c| {
                        s.edits.revisions.get(&c.field) == receipt.confirmed.revisions.get(&c.field)
                    })
                {
                    reconciled = true;
                    for field in &receipt.fields {
                        if s.edits
                            .last_writer
                            .get(field)
                            .is_none_or(|(prev_op, _)| *prev_op <= edit.operation)
                        {
                            s.edits.last_writer.insert(
                                field.clone(),
                                (
                                    edit.operation,
                                    receipt.confirmed.revisions[field.as_str()].clone(),
                                ),
                            );
                        }
                        if field == "appearance.mode" {
                            s.appearance_seq = s.appearance_seq.max(seq);
                        }
                    }
                }
            });
            if !reconciled {
                return Err(fail(FailureKind::Unknown, unconfirmed_msg(), None));
            }
        }
    }
    if has_memory {
        let ws = {
            let live = bridge.snapshot();
            if !edit.source.valid(rpc, &live) {
                if !has_changes {
                    if !live.connected || edit.source.connection == 0 {
                        return Err(fail(FailureKind::Unknown, disconnected_msg(), None));
                    }
                    return Err(fail(FailureKind::Conflict, invalid(), None));
                }
                return Err(fail(FailureKind::Unknown, unknown_msg(), None));
            }
            live.bots
                .iter()
                .find(|b| b.is_global())
                .or_else(|| live.bots.first())
                .ok_or_else(|| fail(FailureKind::InvalidInput, invalid(), None))?
                .workspace_id
                .clone()
        };
        let record = rpc.project_memory_list(&ws).await.map_err(&map_mem_err)?;
        let revision = validate_memory_settings_revision(&record, zh)?;
        if !edit.source.valid(rpc, &bridge.snapshot()) {
            return Err(fail(FailureKind::Unknown, unknown_msg(), None));
        }
        let receipt = rpc
            .call::<peer_contract::registry::ProjectMemorySetSwitches>(
                &peer_contract::params::ProjectMemorySetSwitchesParams {
                    workspace_id: Some(ws),
                    global_enabled: None,
                    project_enabled: None,
                    patch: Some(peer_contract::params::MemorySwitchesPatch {
                        global_enabled: None,
                        project_enabled: None,
                        auto_curate: edit.auto_curate,
                        learn_preferences: edit.learn,
                    }),
                    expected: Some(peer_contract::params::MemoryExpectedRevisions {
                        settings_revision: Some(revision.to_owned()),
                        profile_revision: None,
                    }),
                },
            )
            .await
            .map_err(&map_mem_err)?;
        if !receipt.ok {
            return Err(fail(
                FailureKind::Conflict,
                crate::state::delivery::rejection(
                    &serde_json::to_value(&receipt).unwrap_or_default(),
                    zh,
                ),
                None,
            ));
        }
        if !edit.source.valid(rpc, &bridge.snapshot()) {
            return Err(fail(FailureKind::Unknown, unknown_msg(), None));
        }
        refresh(rpc, bridge).await;
    }
    Ok(())
}

pub async fn directory(rpc: &PeerRpcClient) -> Result<Reading, LocalCoreError> {
    let ConnectionState::Connected { generation, .. } = rpc.state() else {
        return Err(LocalCoreError::Cancelled);
    };
    rpc.read_providers(generation).await
}
pub fn clear_peer(catalog: &mut crate::rpc::RuntimeCatalogState) {
    catalog.engines.retain(|e| e.kind != "peer");
    if let Some(rows) = catalog.roster_instances.as_mut() {
        rows.retain(|e| e.kind != "peer");
    }
}
fn sync_peer_labels(s: &mut RuntimeSnapshot) {
    if let Some(row) = s
        .runtime_directory
        .entries
        .iter_mut()
        .find(|r| r.is_builtin)
    {
        let peer = s.runtime_catalog.engines.iter().find(|e| e.kind == "peer");
        row.models = peer
            .into_iter()
            .flat_map(|e| e.models.iter().map(|m| m.label.clone()))
            .collect();
        row.efforts = peer
            .map(|e| e.supported_efforts.clone())
            .unwrap_or_default();
    }
}
pub fn replace_peer(s: &mut RuntimeSnapshot, next: &mut crate::rpc::RuntimeCatalogState) {
    clear_peer(&mut s.runtime_catalog);
    if let Some(index) = next.engines.iter().position(|e| e.kind == "peer") {
        let peer = next.engines.remove(index);
        if let Some(rows) = s.runtime_catalog.roster_instances.as_mut() {
            rows.insert(0, peer.clone());
        }
        s.runtime_catalog.engines.insert(0, peer);
    }
    sync_peer_labels(s);
}
pub fn install_directory(s: &mut RuntimeSnapshot, dir: Option<&Reading>) {
    s.edits.catalog = None;
    if let Some(d) = dir {
        s.edits.uncertain |= d.uncertain;
        if !s.edits.uncertain {
            s.edits.catalog.clone_from(&d.catalog);
        }
    } else {
        provider_save::Writes::finish(s, provider_save::Outcome::Unknown);
    }
    s.edits.conditions.clear();
    s.edits.routing_revision.clear();
    s.providers.clear();
    if let Some(reading) = dir {
        let d = &reading.selection;
        s.edits.conditions.clone_from(&d.conditions);
        s.edits.routing_revision.clone_from(&d.routing_revision);
        s.providers = decode_providers_list(&d.providers);
        s.settings_domain_errors.remove("providers");
    } else {
        clear_peer(&mut s.runtime_catalog);
        sync_peer_labels(s);
        s.settings_domain_errors.insert(
            "providers".into(),
            if s.locale.starts_with("zh") {
                "无法读取模型配置"
            } else {
                "Unable to read model settings"
            }
            .into(),
        );
    }
}
pub fn publish_directory(s: &mut RuntimeSnapshot, result: &Result<Reading, LocalCoreError>) {
    match result {
        Ok(reading) => install_directory(s, Some(reading)),
        Err(
            LocalCoreError::Timeout { .. }
            | LocalCoreError::Backpressure { .. }
            | LocalCoreError::Protocol { .. },
        ) => {
            // A transient failure is neither an empty directory nor proof of revocation.
            s.edits.catalog = None;
            s.edits.conditions.clear();
            s.edits.routing_revision.clear();
            s.settings_domain_errors
                .insert("providers".into(), provider_save::read_only(s).into());
        }
        Err(LocalCoreError::Rpc(e)) if e.code == peer_contract::errors::CODE_UNAUTHORIZED => {
            install_directory(s, None);
            let msg: String = provider_save::read_only(s).into();
            s.edits.provider_error = Some(msg.clone());
            s.command_error = Some(msg);
            s.settings_saved = None;
            s.edits.saved_domain = None;
        }
        Err(_) => install_directory(s, None),
    }
}
pub async fn budgets(rpc: &PeerRpcClient, bridge: &RuntimeBridge, ticket: Read) {
    let snapshot = bridge.snapshot();
    if !ticket.directory(rpc, &snapshot) {
        return;
    }
    for row in snapshot.providers {
        if !ticket.directory(rpc, &bridge.snapshot()) {
            return;
        }
        if row.group_id.is_empty() {
            continue;
        }
        let Ok(value) = rpc.usage_channel_budget(&row.group_id).await else {
            continue;
        };
        let mut current = false;
        bridge.update_snapshot(|s| {
            current = ticket.directory(rpc, s);
            if current
                && let Some(p) = s.providers.iter_mut().find(|p| {
                    p.id == row.id
                        && p.group_id == row.group_id
                        && p.budget_revision == row.budget_revision
                })
            {
                apply_channel_budget_response(p, &value);
                crate::rpc::usage::reconcile_budget_cards(&mut s.usage_state, &s.providers);
            }
        });
        if !current {
            return;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderBaseline {
    pub id: String,
    pub group: String,
    pub model: Option<String>,
    pub name: String,
    pub url: String,
    pub conditions: Option<ProviderConditions>,
    pub budget: String,
    pub catalog: Option<Arc<Catalog>>,
    pub creating: bool,
}
impl ProviderBaseline {
    pub fn from(row: &LlmProviderRecord, conditions: Option<ProviderConditions>) -> Self {
        Self {
            id: row.id.clone(),
            group: row.group_id.clone(),
            model: row.model_entries.first().map(|m| m.model.clone()),
            name: row.name.clone(),
            url: row.base_url.clone(),
            conditions,
            budget: row.budget_revision.clone(),
            catalog: None,
            creating: false,
        }
    }
    pub fn capture(row: &LlmProviderRecord, catalog: Option<Arc<Catalog>>, creating: bool) -> Self {
        Self {
            catalog,
            creating,
            ..Self::from(row, None)
        }
    }
    #[cfg(test)]
    pub fn patch(&self, row: &LlmProviderRecord) -> Option<Value> {
        if self.id != row.id || self.group != row.group_id {
            return None;
        }
        let c = self.conditions.as_ref()?;
        let name = self.name != row.name;
        let address = self.url != row.base_url;
        let key = row.api_key_masked.trim();
        let secret = !key.is_empty() && !key.contains(['•', '*']);
        let expected = match (name, address, secret) {
            (false, false, false) => return None,
            (true, false, false) => &c.rename,
            (false, true, false) => &c.address,
            _ => &c.complete,
        };
        if expected.is_empty() {
            return None;
        }
        let mut patch =
            json!({"selection":{"id":row.id,"groupId":row.group_id,"expected":expected}});
        if name {
            patch["name"] = json!(row.name);
        }
        if address {
            patch["baseUrl"] = json!(row.base_url);
        }
        if secret {
            patch["apiKey"] = json!(key);
        }
        Some(patch)
    }
}

#[cfg(test)]
pub(crate) mod tests;
