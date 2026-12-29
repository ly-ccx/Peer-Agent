//! Source-bound forms and the only Desktop directory mutation dispatcher.
mod budget;
mod intent;
mod receipt;
use super::*;
pub(crate) use budget::budget;
use edits::{ProviderBaseline, Source};
use intent::Intent;
use peer_contract::directory::{Change, DirectoryResult, Outcome as Reply, Reason};
use peer_core_rpc::LocalCoreError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderSave {
    pub source: Source,
    pub operation: String,
    pub original: Option<ProviderBaseline>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Confirmed(Box<ProviderBaseline>),
    ModelAdded(Box<ProviderBaseline>),
    Budget(String),
    Removed,
    Rejected,
    Unknown,
}

pub(crate) fn read_only(s: &RuntimeSnapshot) -> &'static str {
    if s.locale.starts_with("zh") {
        "当前只能查看，修改尚未提交"
    } else {
        "View only. Your changes have not been submitted."
    }
}

pub(crate) fn changed(s: &RuntimeSnapshot) -> &'static str {
    if s.locale.starts_with("zh") {
        "内容已变化，草稿已保留。请重新选择后再试"
    } else {
        "The content changed. Your draft was kept. Select it again and retry."
    }
}

fn uncertain(s: &RuntimeSnapshot) -> &'static str {
    if s.locale.starts_with("zh") {
        "正在核对修改结果，请勿重复提交"
    } else {
        "Checking your changes. Please do not submit them again."
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Writes {
    pending: Option<(String, String)>,
    pub results: std::collections::BTreeMap<String, (String, Outcome)>,
}

impl Writes {
    pub fn blocked(&self, id: &str) -> bool {
        self.pending.is_some() || matches!(self.results.get(id), Some((_, Outcome::Unknown)))
    }
    pub fn admit(s: &mut RuntimeSnapshot, row: &LlmProviderRecord, edit: &ProviderSave) -> bool {
        let intent = edit
            .original
            .as_ref()
            .and_then(|old| Intent::save(old, row));
        Self::start(s, edit, intent.as_ref(), false)
    }
    pub fn admit_related(s: &mut RuntimeSnapshot, edit: &ProviderSave) -> bool {
        Self::start(s, edit, None, true)
    }
    pub fn admit_command(s: &mut RuntimeSnapshot, cmd: &AppCommand) -> bool {
        let (edit, intent) = match cmd {
            AppCommand::SaveProvider(row, edit) => return Self::admit(s, row, edit),
            AppCommand::SaveChannelBudget { edit, .. } => return Self::admit_related(s, edit),
            AppCommand::RemoveProvider(edit) => (edit, edit.remove(None)),
            AppCommand::RemoveProviderModel { provider_id, edit } => {
                (edit, edit.remove(Some(provider_id)))
            }
            AppCommand::AddProviderModel { edit, model, label } => {
                (edit, edit.add(model, label.as_deref()))
            }
            _ => return false,
        };
        Self::start(s, edit, intent.as_ref(), false)
    }
    fn start(
        s: &mut RuntimeSnapshot,
        edit: &ProviderSave,
        intent: Option<&Intent>,
        budget: bool,
    ) -> bool {
        let Some(old) = &edit.original else {
            return false;
        };
        if !s.connected || edit.source.connection == 0 || edit.source != s.edits.source {
            return false;
        }
        let unknown = s.edits.uncertain
            || matches!(
                s.edits.providers.results.get(&old.id),
                Some((_, Outcome::Unknown))
            );
        let allowed = if budget {
            old.can_budget(s)
        } else {
            intent
                .zip(s.edits.catalog.as_ref())
                .is_some_and(|(intent, current)| intent.permitted(current))
        };
        if unknown || !allowed || s.edits.providers.pending.is_some() {
            let message = if unknown || s.edits.providers.pending.is_some() {
                uncertain(s)
            } else if s.edits.catalog.is_none() || (!budget && intent.is_none()) {
                read_only(s)
            } else {
                changed(s)
            };
            let msg: String = message.into();
            s.edits.provider_error = Some(msg.clone());
            s.command_error = Some(msg);
            s.settings_saved = None;
            s.edits.saved_domain = None;
            if !unknown && s.edits.providers.pending.is_none() {
                s.edits
                    .providers
                    .results
                    .insert(old.id.clone(), (edit.operation.clone(), Outcome::Rejected));
            }
            return false;
        }
        s.edits.directory += 1;
        s.settings_saved = None;
        s.edits.saved_domain = None;
        let prior_provider_error = s.edits.owns_provider_error(s.command_error.as_deref());
        s.edits.provider_error = None;
        if prior_provider_error {
            s.command_error = s
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.message.clone());
        } else if !s.edits.owns_command_error(s.command_error.as_deref()) {
            s.command_error = None;
        }
        s.edits.providers.pending = Some((old.id.clone(), edit.operation.clone()));
        true
    }
    fn owns(&self, id: &str, op: &str) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(key, ticket)| key == id && ticket == op)
    }
    pub fn finish(s: &mut RuntimeSnapshot, outcome: Outcome) {
        let Some((key, op)) = s.edits.providers.pending.take() else {
            return;
        };
        match &outcome {
            Outcome::Rejected => {
                let msg: String = changed(s).into();
                s.edits.provider_error = Some(msg.clone());
                s.command_error = Some(msg);
                s.settings_saved = None;
                s.edits.saved_domain = None;
            }
            Outcome::Unknown => {
                let msg: String = uncertain(s).into();
                s.edits.provider_error = Some(msg.clone());
                s.command_error = Some(msg);
                s.settings_saved = None;
                s.edits.saved_domain = None;
            }
            _ => {
                let own_error = s
                    .command_error
                    .as_deref()
                    .is_some_and(|e| !s.edits.owns_command_error(Some(e)));
                if !own_error {
                    s.edits.provider_error = None;
                    s.settings_saved = Some(std::time::Instant::now());
                    s.edits.saved_domain = Some(edits::SavedDomain::Providers);
                }
            }
        }
        s.edits.providers.results.insert(key, (op, outcome));
    }
}

impl ProviderBaseline {
    fn can_budget(&self, s: &RuntimeSnapshot) -> bool {
        !self.creating
            && !s.edits.uncertain
            && !self.budget.is_empty()
            && self
                .catalog
                .as_ref()
                .zip(s.edits.catalog.as_ref())
                .is_some_and(|(old, current)| {
                    old.scope == current.scope
                        && !current.unverified.contains(&self.group)
                        && old
                            .group(&self.group)
                            .is_some_and(|g| g.conditions.complete.is_some())
                        && current
                            .group(&self.group)
                            .is_some_and(|g| g.conditions.complete.is_some())
                })
            && s.providers
                .iter()
                .any(|p| self.matches(p) && self.budget == p.budget_revision)
    }
    fn matches(&self, row: &LlmProviderRecord) -> bool {
        row.id == self.id
            && row.group_id == self.group
            && row.model_entries.first().map(|m| &m.model) == self.model.as_ref()
    }
}

impl ProviderSave {
    fn current(&self, rpc: &PeerRpcClient, bridge: &RuntimeBridge, s: &RuntimeSnapshot) -> bool {
        self.source.valid(rpc, s)
            && bridge.current_reader(rpc)
            && self
                .original
                .as_ref()
                .is_some_and(|old| s.edits.providers.owns(&old.id, &self.operation))
    }
    fn finish(&self, rpc: &PeerRpcClient, bridge: &RuntimeBridge, result: Outcome) {
        bridge.update_snapshot(|s| {
            if self.current(rpc, bridge, s) {
                Writes::finish(s, result)
            }
        });
    }
    fn remove(&self, row: Option<&str>) -> Option<Intent> {
        Intent::bind(
            self.original.as_ref()?,
            row,
            if row.is_some() {
                Change::RemoveRow {}
            } else {
                Change::RemoveGroup {}
            },
        )
    }
    fn add(&self, model: &str, label: Option<&str>) -> Option<Intent> {
        if label.is_some() || model.trim().is_empty() {
            return None;
        }
        Intent::bind(
            self.original.as_ref()?,
            None,
            Change::AddModel {
                model: model.trim().to_owned(),
            },
        )
    }

    pub(super) async fn delete(
        self,
        rpc: &PeerRpcClient,
        bridge: &RuntimeBridge,
        row: Option<&str>,
    ) {
        let intent = self.remove(row);
        self.send(rpc, bridge, intent).await
    }

    async fn send(self, rpc: &PeerRpcClient, bridge: &RuntimeBridge, intent: Option<Intent>) {
        let (Some(intent), Some(old)) = (intent, &self.original) else {
            return self.finish(rpc, bridge, Outcome::Rejected);
        };
        let mut lane = rpc.directory.lock().await;
        let snapshot = bridge.snapshot();
        if !self.current(rpc, bridge, &snapshot) {
            return;
        }
        if !snapshot
            .edits
            .catalog
            .as_ref()
            .is_some_and(|c| intent.permitted(c))
        {
            return self.finish(rpc, bridge, Outcome::Rejected);
        }
        // Last cancellation point before allocating a number. No await between
        // reservation and polling the pinned transport. Dropping the future
        // after this point deliberately leaves the request unresolved.
        let generation = self.source.connection;
        let Some(request) = lane.begin(
            generation,
            &intent.before.scope,
            intent.target.clone(),
            intent.change.clone(),
        ) else {
            return self.finish(
                rpc,
                bridge,
                if lane.restricted() {
                    Outcome::Unknown
                } else {
                    Outcome::Rejected
                },
            );
        };
        let result = rpc
            .inner()
            .mutate_directory(generation, &request, Default::default())
            .await;
        let reply = match result {
            Ok(DirectoryResult {
                version,
                scope,
                operation,
                target,
                action,
                outcome,
            }) if version == request.version
                && scope == request.scope
                && operation == request.operation
                && target == request.target
                && action == request.change.action() =>
            {
                Some(outcome)
            }
            Err(LocalCoreError::Rpc(e)) if e.code == peer_contract::errors::CODE_UNAUTHORIZED => {
                self.deny(rpc, bridge);
                return;
            }
            _ => None,
        };
        if let Some(Reply::Rejected { reason }) = &reply {
            if *reason != Reason::Sequence {
                lane.settle(&request);
            }
            if *reason == Reason::Denied {
                self.deny(rpc, bridge);
                return;
            }
        }
        if matches!(reply, Some(Reply::Unchanged {})) {
            lane.settle(&request);
        }
        if !self.current(rpc, bridge, &bridge.snapshot()) {
            return;
        }
        let ticket = edits::Read::issue(rpc, bridge, true, false);
        if ticket.source != self.source {
            return;
        }
        let mut read = lane.read(rpc, generation).await;
        let mut readonly = false;
        let outcome = match reply {
            Some(Reply::Committed { effects }) => {
                let verified = read
                    .as_ref()
                    .ok()
                    .and_then(|d| d.catalog.as_deref())
                    .and_then(|after| intent.verify(&effects, after, old));
                if verified.is_some() {
                    lane.settle(&request);
                }
                verified.unwrap_or(Outcome::Unknown)
            }
            Some(Reply::Rejected {
                reason: Reason::Sequence,
            }) => Outcome::Unknown,
            Some(Reply::Rejected { reason }) => {
                readonly = matches!(
                    reason,
                    Reason::IsolationRequired
                        | Reason::CredentialsUnproven
                        | Reason::Unsupported
                        | Reason::Incomplete
                );
                Outcome::Rejected
            }
            Some(Reply::Unchanged {}) => Outcome::Rejected,
            _ => Outcome::Unknown,
        };
        let outcome = if lane.restricted() {
            Outcome::Unknown
        } else {
            outcome
        };
        if let Ok(r) = &mut read {
            r.uncertain = lane.restricted();
        }
        drop(lane);
        let mut refresh = false;
        bridge.update_snapshot(|s| {
            if !self.current(rpc, bridge, s) {
                return;
            }
            if matches!(outcome, Outcome::Unknown) {
                s.edits.uncertain = true;
                s.edits.catalog = None;
            }
            Writes::finish(s, outcome);
            if readonly {
                let msg: String = read_only(s).into();
                s.edits.provider_error = Some(msg.clone());
                s.command_error = Some(msg);
                s.settings_saved = None;
                s.edits.saved_domain = None;
            }
            if ticket.directory(rpc, s) {
                edits::publish_directory(s, &read);
                refresh = read.is_ok();
            }
        });
        if refresh && let Ok(dir) = read {
            refresh_provider_details(rpc, bridge, ticket, &dir.selection.providers).await;
        }
    }

    fn deny(&self, rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
        bridge.update_snapshot(|s| {
            if self.current(rpc, bridge, s) {
                s.edits.directory += 1;
                Writes::finish(s, Outcome::Rejected);
                edits::install_directory(s, None);
                let msg: String = read_only(s).into();
                s.edits.provider_error = Some(msg.clone());
                s.command_error = Some(msg);
                s.settings_saved = None;
                s.edits.saved_domain = None;
            }
        })
    }
}

pub(super) async fn save(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    row: LlmProviderRecord,
    edit: ProviderSave,
) {
    let intent = edit
        .original
        .as_ref()
        .and_then(|old| Intent::save(old, &row));
    edit.send(rpc, bridge, intent).await
}

pub(super) async fn add_model(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    edit: ProviderSave,
    model: String,
    label: Option<String>,
) {
    let intent = edit.add(&model, label.as_deref());
    edit.send(rpc, bridge, intent).await
}

#[cfg(test)]
mod tests;
