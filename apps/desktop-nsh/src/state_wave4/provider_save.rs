//! A write reply proves what was written. Only a matching subsequent read can
//! supply conditions for the next edit. A notification alone proves neither.
use super::*;
use edits::{ProviderBaseline, Source};
use peer_contract::responses::Provider;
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
    Rejected,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Check {
    original: Option<ProviderBaseline>,
    id: String,
    group: String,
    name: String,
    url: String,
    model: Option<String>,
    secret: bool,
    renamed: bool,
    addressed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Writes {
    pending: Option<(String, String)>,
    check: Option<Check>,
    pub results: std::collections::BTreeMap<String, (String, Outcome)>,
}

impl Writes {
    pub fn blocked(&self, id: &str) -> bool {
        self.pending.is_some() || matches!(self.results.get(id), Some((_, Outcome::Unknown)))
    }
    pub fn admit(s: &mut RuntimeSnapshot, row: &LlmProviderRecord, edit: &ProviderSave) -> bool {
        if !s.connected
            || edit.source.connection == 0
            || edit.source != s.edits.source
            || s.edits.providers.pending.is_some()
        {
            return false;
        }
        let allowed = !row.api_key_masked.contains(['•', '*'])
            && match &edit.original {
                None => {
                    row.id.starts_with("prov-custom-")
                        && !s.settings_domain_errors.contains_key("providers")
                }
                Some(old) => {
                    old.patch(row).is_some()
                        && s.edits.conditions.contains_key(&row.id)
                        && s.providers
                            .iter()
                            .any(|p| p.id == row.id && p.group_id == row.group_id)
                }
            };
        if !allowed || s.edits.providers.blocked(&row.id) {
            s.command_error = Some(
                if s.locale.starts_with("zh") {
                    "请核对渠道配置，输入已保留。"
                } else {
                    "Check the provider settings. Your input was kept."
                }
                .into(),
            );
            if !s.edits.providers.blocked(&row.id) {
                s.edits
                    .providers
                    .results
                    .insert(row.id.clone(), (edit.operation.clone(), Outcome::Rejected));
            }
            return false;
        }
        s.edits.directory += 1;
        s.settings_saved = None;
        s.command_error = None;
        s.edits.providers.pending = Some((row.id.clone(), edit.operation.clone()));
        true
    }

    fn owns(&self, id: &str, op: &str) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(key, ticket)| key == id && ticket == op)
    }

    pub fn finish(s: &mut RuntimeSnapshot, outcome: Outcome) {
        let Some((key, operation)) = s.edits.providers.pending.take() else {
            return;
        };
        s.edits.providers.check = None;
        let zh = s.locale.starts_with("zh");
        match &outcome {
            Outcome::Confirmed(_) => {
                if s.command_error.is_none() && s.edits.failed.is_empty() {
                    s.settings_saved = Some(std::time::Instant::now());
                }
            }
            Outcome::Rejected => {
                s.command_error = Some(
                    if zh {
                        "渠道未保存，请核对更改。输入已保留。"
                    } else {
                        "Provider not saved. Check your changes. Your input was kept."
                    }
                    .into(),
                )
            }
            Outcome::Unknown => {
                s.command_error = Some(
                    if zh {
                        "暂时无法确认保存结果，请核对渠道配置。输入已保留。"
                    } else {
                        "Save unconfirmed. Check the provider settings. Your input was kept."
                    }
                    .into(),
                )
            }
        }
        s.edits.providers.results.insert(key, (operation, outcome));
    }

    pub(super) fn reconcile(
        s: &mut RuntimeSnapshot,
        dir: Option<&peer_contract::responses::ProviderDirectory>,
    ) {
        let Some(dir) = dir else {
            Self::finish(s, Outcome::Unknown);
            return;
        };
        let Some(check) = s.edits.providers.check.take() else {
            return;
        };
        let next = check.verify(dir);
        Self::finish(
            s,
            next.map(Box::new)
                .map_or(Outcome::Unknown, Outcome::Confirmed),
        );
    }
}

impl Check {
    fn receipt(edit: &ProviderSave, row: &LlmProviderRecord, reply: Provider) -> Option<Self> {
        let group = reply.group_id?;
        let name = reply.name?;
        let url = reply.base_url?;
        let secret = !row.api_key_masked.trim().is_empty();
        if reply.id.is_empty()
            || group.is_empty()
            || (secret && reply.api_key_configured != Some(true))
        {
            return None;
        }
        if let Some(old) = &edit.original {
            if old.id != reply.id
                || old.group != group
                || old.model != reply.model
                || (row.name != old.name && name != row.name)
                || (row.base_url != old.url && url != row.base_url)
            {
                return None;
            }
        } else if name != row.name || url != row.base_url {
            return None;
        }
        let renamed = edit
            .original
            .as_ref()
            .is_none_or(|old| old.name != row.name);
        let addressed = edit
            .original
            .as_ref()
            .is_none_or(|old| old.url != row.base_url);
        Some(Self {
            renamed,
            addressed,
            original: edit.original.clone(),
            id: reply.id,
            group,
            name,
            url,
            model: reply.model,
            secret,
        })
    }

    fn verify(self, dir: &peer_contract::responses::ProviderDirectory) -> Option<ProviderBaseline> {
        let mut matches = dir.providers.iter().filter(|p| p.id == self.id);
        let row = matches.next()?;
        if matches.next().is_some()
            || row.group_id.as_ref() != Some(&self.group)
            || row.model != self.model
            || row.name.as_ref() != Some(&self.name)
            || row.base_url.as_ref() != Some(&self.url)
            || (self.secret && row.api_key_configured != Some(true))
        {
            return None;
        }
        let mut conditions = dir.conditions.get(&self.id)?.clone();
        if conditions.complete.is_empty()
            || conditions.rename.is_empty()
            || conditions.address.is_empty()
        {
            return None;
        }
        let mut next = ProviderBaseline {
            id: self.id,
            group: self.group,
            model: self.model,
            name: self.name,
            url: self.url,
            conditions: None,
            budget: String::new(),
        };
        if let Some(old) = self.original {
            let prior = old.conditions?;
            next.budget = old.budget;
            if !self.secret && self.renamed != self.addressed {
                // The reciprocal stamp includes the target and every other
                // field except the one just written. Never adopt a concurrent
                // writer's sibling or use their full selection for a batch.
                let sibling_changed = if self.renamed {
                    old.url != next.url
                } else {
                    old.name != next.name
                };
                if sibling_changed {
                    conditions.complete.clear();
                } else if self.renamed && prior.address != conditions.address
                    || self.addressed && prior.rename != conditions.rename
                {
                    return None;
                }
            }
            if !self.renamed && !self.secret {
                next.name = old.name;
                conditions.rename = prior.rename;
            }
            if !self.addressed && !self.secret {
                next.url = old.url;
                conditions.address = prior.address;
            }
        }
        next.conditions = Some(conditions);
        Some(next)
    }
}

pub(super) async fn save(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    row: LlmProviderRecord,
    edit: ProviderSave,
) {
    let current = |s: &RuntimeSnapshot| {
        edit.source.valid(rpc, s)
            && bridge.current_reader(rpc)
            && s.edits.providers.owns(&row.id, &edit.operation)
    };
    if !current(&bridge.snapshot()) {
        return;
    }
    let result = if let Some(old) = &edit.original {
        let Some(patch) = old.patch(&row) else { return };
        rpc.checked_request::<peer_contract::registry::ProviderApply>(patch)
            .await
    } else {
        let mut payload = json!({"name":row.name,"channelId":row.channel_id,"provider":"openai","baseUrl":row.base_url,"authMethod":row.auth_method});
        if !row.api_key_masked.trim().is_empty() && !row.api_key_masked.contains(['•', '*']) {
            payload["apiKey"] = json!(row.api_key_masked.trim());
        }
        if let Some(first) = row.models.first() {
            payload["model"] = json!(first);
        }
        rpc.llm_provider_add(payload).await
    };
    let mut refresh = None;
    bridge.update_snapshot(|s| {
        if !current(s) {
            return;
        }
        s.edits.directory += 1;
        refresh = Some(edits::Read {
            source: edit.source,
            directory: s.edits.directory,
            preferences: s.edits.preferences,
        });
        match result {
            Ok(reply) => match Check::receipt(&edit, &row, reply) {
                Some(check) => s.edits.providers.check = Some(check),
                None => Writes::finish(s, Outcome::Unknown),
            },
            Err(LocalCoreError::Rpc(e)) if e.code == -32003 => {
                Writes::finish(s, Outcome::Rejected);
                edits::install_directory(s, None);
                refresh = None;
            }
            Err(LocalCoreError::Rpc(e)) if matches!(e.code, -32602..=-32600) => {
                Writes::finish(s, Outcome::Rejected)
            }
            Err(_) => Writes::finish(s, Outcome::Unknown),
        }
    });
    if let Some(ticket) = refresh {
        refresh_directory(rpc, bridge, ticket).await;
    }
}
