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
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Publication {
    pub source: Source,
    pub preferences: u64,
    pub directory: u64,
    pub revisions: Revisions,
    pub conditions: BTreeMap<String, ProviderConditions>,
    pub providers: provider_save::Writes,
    pub catalog: Option<Arc<Catalog>>,
    pub uncertain: bool,
    pub routing_revision: String,
    pub confirmed: u64,
    pub failed: BTreeMap<String, u64>,
    pub last_writer: BTreeMap<String, (u64, String)>,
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
                if s.edits.source.client != 0 {
                    // A -> B -> A can reuse both the client and its transport
                    // generation. Never revive a detached callback's owner.
                    source.attachment += 1;
                    s.providers.clear();
                    s.runtime_catalog = Default::default();
                    s.runtime_directory = Default::default();
                    s.model_routing = Default::default();
                    if s.edits.source.client != source.client {
                        s.settings_state = Default::default();
                        s.appearance_seq = 0;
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
                    probe: s.edits.probe + 1,
                    ..Default::default()
                };
            }
            if dir {
                s.model_feedback.retain(|_, v| v["busy"] != true);
                s.edits.directory += 1;
            }
            if prefs {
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
pub async fn read(rpc: &PeerRpcClient) -> Result<PreferenceView, LocalCoreError> {
    match rpc
        .call::<peer_contract::registry::ReadPreferences>(&peer_contract::wire::Empty {})
        .await
    {
        Err(e) if unsupported(&e) => Ok(PreferenceView {
            settings: rpc.get_settings_raw().await?,
            revisions: Default::default(),
        }),
        result => result,
    }
}
pub fn publish(s: &mut RuntimeSnapshot, view: &PreferenceView) {
    s.edits.revisions.clone_from(&view.revisions);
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
pub async fn refresh(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    let ticket = Read::issue(rpc, bridge, false, true);
    if !ticket.preferences(rpc, &bridge.snapshot()) {
        return;
    }
    let result = read(rpc).await;
    bridge.update_snapshot(|s| {
        if ticket.preferences(rpc, s) {
            match result {
                Ok(view) => {
                    publish(s, &view);
                    s.settings_domain_errors.remove("settings");
                }
                Err(_) => {
                    s.edits.revisions.clear();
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
        previous: &BTreeMap<String, u64>,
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
        for key in intent.keys() {
            if let Some(op) = previous.get(&key) {
                intent.predecessors.insert(key, *op);
            }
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
impl Publication {
    pub fn settle(&mut self, op: u64, keys: Vec<String>, ok: bool) {
        for key in keys {
            if ok {
                self.failed.remove(&key);
            } else if self
                .last_writer
                .get(&key)
                .is_none_or(|(writer, _)| *writer != op)
            {
                self.failed.insert(key, op);
            }
        }
        if ok {
            self.confirmed = op;
        }
    }
}
pub async fn write(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    mut edit: Intent,
    seq: u64,
) -> Result<(), String> {
    let state = bridge.snapshot();
    let zh = state.locale.starts_with("zh");
    let invalid = || {
        if zh {
            "无法确认设置，请检查偏好值或版本".to_owned()
        } else {
            "Could not verify preferences or version".to_owned()
        }
    };
    if !edit.source.valid(rpc, &state) {
        return Err(invalid());
    }
    let explain = |e| crate::state::delivery::error(&e, zh);
    if edit.changes.is_empty() && edit.learn.is_none() && edit.auto_curate.is_none() {
        return Err(invalid());
    }
    if !edit.changes.is_empty() {
        for change in &mut edit.changes {
            if let Some((op, revision)) = state.edits.last_writer.get(&change.field)
                && edit.predecessors.get(&change.field) == Some(op)
            {
                change.expected.clone_from(revision);
            }
            if change.expected.is_empty() {
                return Err(if zh {
                    "请更新服务后保存，输入已保留。"
                } else {
                    "Update Core to save. Your input was kept."
                }
                .into());
            }
            if change.field == "emergencyStopHotkey" {
                let PreferenceAction::Set(peer_contract::params::AppearancePreference::Text(key)) =
                    &change.change
                else {
                    return Err(invalid());
                };
                crate::platform::hotkeys::normalize_nsh_accelerator(key, cfg!(target_os = "macos"))
                    .map_err(|_| invalid())?;
            }
        }
        let mut issued = None;
        bridge.update_snapshot(|s| {
            if edit.source.valid(rpc, s) {
                s.edits.preferences += 1;
                issued = Some(s.edits.preferences);
                s.settings_saved = None;
            }
        });
        let issued = issued.ok_or_else(invalid)?;
        let request = ApplyPreferencesParams {
            operation: edit.operation.to_string(),
            changes: edit.changes,
        };
        let result = rpc
            .call::<peer_contract::registry::ApplyPreferences>(&request)
            .await;
        if !edit.source.valid(rpc, &bridge.snapshot()) {
            return Err(invalid());
        }
        let receipt = match result {
            Ok(v) => v,
            Err(LocalCoreError::Rpc(e)) if e.message.contains("PREFERENCE_CONFLICT") => {
                refresh(rpc, bridge).await;
                return Err(if zh {
                    "这项设置已在别处更改，你的输入已保留。"
                } else {
                    "This setting changed elsewhere. Your input was kept."
                }
                .into());
            }
            Err(e) => {
                if !matches!(&e, LocalCoreError::Rpc(err) if matches!(err.code,-32602..=-32600)) {
                    refresh(rpc, bridge).await;
                }
                return Err(explain(e));
            }
        };
        let confirmed_json =
            serde_json::to_value(&receipt.confirmed.settings).map_err(|_| invalid())?;
        if request.changes.iter().any(|change| {
            let PreferenceAction::Set(value) = &change.change else {
                return true;
            };
            let actual = change.field.split_once('.').map_or_else(
                || confirmed_json.get(&change.field),
                |(k, f)| confirmed_json.get(k).and_then(|v| v.get(f)),
            );
            actual != serde_json::to_value(value).ok().as_ref()
        }) || receipt.operation != request.operation
            || !receipt
                .fields
                .iter()
                .eq(request.changes.iter().map(|c| &c.field))
            || receipt
                .fields
                .iter()
                .any(|k| !receipt.confirmed.revisions.contains_key(k))
        {
            refresh(rpc, bridge).await;
            return Err(invalid());
        }
        // A notification can race the reply. Keep the newer projection and
        // reconcile once if it did not observe this operation's leaves.
        let mut accepted = false;
        let mut reconcile = false;
        bridge.update_snapshot(|s| {
            if edit.source.valid(rpc, s) {
                accepted = true;
                if issued == s.edits.preferences {
                    s.edits.preferences += 1;
                    publish(s, &receipt.confirmed);
                } else {
                    reconcile = receipt
                        .fields
                        .iter()
                        .any(|k| s.edits.revisions.get(k) != receipt.confirmed.revisions.get(k));
                }
                for field in receipt.fields {
                    s.edits.last_writer.insert(
                        field.clone(),
                        (edit.operation, receipt.confirmed.revisions[&field].clone()),
                    );
                    if field == "appearance.mode" {
                        s.appearance_seq = s.appearance_seq.max(seq);
                    }
                }
            }
        });
        if !accepted {
            return Err(invalid());
        }
        if reconcile {
            refresh(rpc, bridge).await;
            let now = bridge.snapshot();
            if !edit.source.valid(rpc, &now)
                || request.changes.iter().any(|c| {
                    now.edits.revisions.get(&c.field) != receipt.confirmed.revisions.get(&c.field)
                })
            {
                return Err(invalid());
            }
        }
    }
    if edit.auto_curate.is_some() || edit.learn.is_some() {
        let ws = &state
            .bots
            .iter()
            .find(|b| b.is_global())
            .or_else(|| state.bots.first())
            .ok_or_else(invalid)?
            .workspace_id;
        let record = rpc.project_memory_list(ws).await.map_err(explain)?;
        let revision = record
            .policy
            .as_ref()
            .and_then(|p| p.settings_revision.as_deref())
            .ok_or_else(invalid)?;
        if !edit.source.valid(rpc, &bridge.snapshot()) {
            return Err(invalid());
        }
        let receipt = rpc
            .call::<peer_contract::registry::ProjectMemorySetSwitches>(
                &peer_contract::params::ProjectMemorySetSwitchesParams {
                    workspace_id: Some(ws.to_owned()),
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
            .map_err(explain)?;
        if !receipt.ok {
            return Err(crate::state::delivery::rejection(
                &serde_json::to_value(&receipt).unwrap_or_default(),
                zh,
            ));
        }
        if !edit.source.valid(rpc, &bridge.snapshot()) {
            return Err(invalid());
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
            s.command_error = Some(provider_save::read_only(s).into());
            s.settings_saved = None;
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
mod tests;
