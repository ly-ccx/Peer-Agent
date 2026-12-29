//! The originating view is immutable. A fresh directory may veto a command,
//! but its references are never used to construct or continue that command.
use super::{Outcome, ProviderBaseline};
use crate::rpc::{LlmProviderRecord, directory::Catalog};
use peer_contract::directory::*;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Intent {
    pub before: Arc<Catalog>,
    pub group: String,
    pub row: Option<String>,
    pub target: String,
    pub change: Change,
}

impl Intent {
    pub fn save(old: &ProviderBaseline, row: &LlmProviderRecord) -> Option<Self> {
        if old.group != row.group_id || old.id != row.id || !row.api_key_masked.is_empty() {
            return None;
        }
        let change = if old.creating {
            if row.channel_id != "openai-compatible"
                || row.auth_method != "api_key"
                || row.service_template_id.is_some()
                || row.models.len() != 1
            {
                return None;
            }
            Change::Create {
                name: row.name.clone(),
                channel_id: row.channel_id.clone(),
                base_url: row.base_url.clone(),
                model: row.models[0].clone(),
            }
        } else {
            match (old.name != row.name, old.url != row.base_url) {
                (true, false) => Change::Rename {
                    name: row.name.clone(),
                },
                (false, true) => Change::Address {
                    base_url: row.base_url.clone(),
                },
                (true, true) => Change::EditChannel {
                    name: row.name.clone(),
                    base_url: row.base_url.clone(),
                },
                (false, false) => return None,
            }
        };
        Self::bind(old, None, change)
    }

    pub fn bind(old: &ProviderBaseline, row: Option<&str>, change: Change) -> Option<Self> {
        let before = old.catalog.clone()?;
        if before.unverified.contains(&old.group)
            || !before.allows(change.action())
            || old.creating != matches!(change, Change::Create { .. })
        {
            return None;
        }
        let group = before.group(&old.group);
        if !old.creating
            && (group?.rows.first().map_or(&group?.id, |r| &r.id) != &old.id
                || group?.rows.first().map(|r| &r.model) != old.model.as_ref())
        {
            return None;
        }
        let entry = row.and_then(|id| group?.rows.iter().find(|m| m.id == id));
        let target = match &change {
            Change::Rename { .. } => group?.conditions.rename.as_ref()?,
            Change::Address { .. } => group?.conditions.address.as_ref()?,
            Change::EditChannel { .. } | Change::RemoveGroup {} | Change::AddModel { .. } => {
                group?.conditions.complete.as_ref()?
            }
            Change::RemoveRow {} | Change::ChangeModel { .. } => {
                entry?.conditions.complete.as_ref()?
            }
            Change::Create { .. } => &before.create,
            Change::CopyNew { .. } | Change::CopyRow { .. } => {
                if group?.auth_method.contains("oauth") {
                    return None;
                }
                if let Change::CopyRow { destination } = &change {
                    let dest = before
                        .groups
                        .iter()
                        .find(|g| g.conditions.complete.as_ref() == Some(destination))?;
                    if before.unverified.contains(&dest.id) || dest.auth_method.contains("oauth") {
                        return None;
                    }
                }
                entry?.conditions.complete.as_ref()?
            }
            Change::Compensate {} => return None,
        }
        .clone();
        if target.is_empty() {
            return None;
        }
        Some(Self {
            before,
            group: old.group.clone(),
            row: row.map(str::to_owned),
            target,
            change,
        })
    }

    pub fn permitted(&self, latest: &Catalog) -> bool {
        self.before.scope == latest.scope
            && !latest.unverified.contains(&self.group)
            && latest.allows(self.change.action())
    }

    pub fn verify(
        &self,
        effects: &Effects,
        after: &Catalog,
        original: &ProviderBaseline,
    ) -> Option<Outcome> {
        if after.unverified.contains(&self.group)
            || after.unverified.contains(&effects.group_id)
            || self.before.scope != after.scope
            || effects.compensation.is_some()
        {
            return None;
        }
        let source = self.before.group(&self.group);
        let destination = match &self.change {
            Change::CopyRow { destination } => self
                .before
                .groups
                .iter()
                .find(|g| g.conditions.complete.as_ref() == Some(destination)),
            Change::Create { .. } | Change::CopyNew { .. } => None,
            _ => source,
        };
        let id = &effects.group_id;
        let new_group = matches!(self.change, Change::Create { .. } | Change::CopyNew { .. });
        if id.is_empty()
            || if new_group {
                self.before.group(id).is_some()
                    || self
                        .before
                        .groups
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.id == *id)
            } else {
                destination?.id != *id
            }
        {
            return None;
        }
        let mut added = vec![];
        let mut removed = vec![];

        let mut expected = destination.cloned();
        match &self.change {
            Change::RemoveGroup {} => {
                removed.extend(expected.take()?.rows.into_iter().map(|m| m.id));
            }
            Change::RemoveRow {} => {
                let g = expected.as_mut()?;
                let row = self.row.as_ref()?;
                let i = g.rows.iter().position(|m| &m.id == row)?;
                removed.push(g.rows.remove(i).id);
            }
            Change::Rename { .. } | Change::Address { .. } | Change::EditChannel { .. } => {
                let g = expected.as_mut()?;
                let reply = effects.group.as_ref()?;
                // Only the independent sibling may already differ from the frozen form.
                match &self.change {
                    Change::Rename { name } => {
                        g.name.clone_from(name);
                        g.base_url.clone_from(&reply.base_url);
                    }
                    Change::Address { base_url } => {
                        g.base_url.clone_from(base_url);
                        g.name.clone_from(&reply.name);
                    }
                    Change::EditChannel { name, base_url } => {
                        g.name.clone_from(name);
                        g.base_url.clone_from(base_url);
                    }
                    _ => unreachable!(),
                }
                if g.name == source?.name && g.base_url == source?.base_url {
                    return None;
                }
            }
            Change::ChangeModel { model } => {
                let row = self.row.as_ref()?;
                let m = expected.as_mut()?.rows.iter_mut().find(|m| &m.id == row)?;
                if m.model == *model {
                    return None;
                }
                m.model.clone_from(model);
            }
            Change::Create { .. }
            | Change::AddModel { .. }
            | Change::CopyRow { .. }
            | Change::CopyNew { .. } => {
                let [new_id] = effects.added.as_slice() else {
                    return None;
                };
                if new_id.is_empty()
                    || new_id == id
                    || self.before.group(new_id).is_some()
                    || self
                        .before
                        .groups
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.id == *new_id)
                {
                    return None;
                }
                let model = match &self.change {
                    Change::Create {
                        name,
                        channel_id,
                        base_url,
                        model,
                    } => {
                        expected = Some(DirectoryGroup {
                            id: id.clone(),
                            name: name.clone(),
                            channel_id: channel_id.clone(),
                            base_url: base_url.clone(),
                            auth_method: "api_key".into(),
                            rows: vec![],
                            conditions: Conditions::default(),
                        });
                        model
                    }
                    Change::AddModel { model } => model,
                    Change::CopyRow { .. } | Change::CopyNew { .. } => {
                        if let Change::CopyNew { name } = &self.change {
                            let mut new = source?.clone();
                            new.id.clone_from(id);
                            new.name.clone_from(name);
                            new.rows.clear();
                            expected = Some(new);
                        }
                        let row = self.row.as_ref()?;
                        &source?.rows.iter().find(|m| &m.id == row)?.model
                    }
                    _ => unreachable!(),
                };
                let g = expected.as_mut()?;
                if g.rows.iter().any(|r| r.model == *model) {
                    return None;
                }
                g.rows.push(DirectoryRow {
                    id: new_id.clone(),
                    model: model.clone(),
                    is_default: false,
                    conditions: Conditions::default(),
                });
                added.push(new_id.clone());
            }
            Change::Compensate {} => return None,
        }
        if effects.added != added || effects.removed != removed {
            return None;
        }
        self.verify_delta(effects, after, &mut expected)?;
        // Removing a model keeps its channel, including an empty one.
        // Continue from the receipt's remaining rows and conditions just as
        // for an add. Only removal of the channel itself detaches its form.
        if matches!(self.change, Change::RemoveGroup {}) {
            return Some(Outcome::Removed);
        }
        let mut confirmed = effects.group.clone()?;
        let mut next = original.clone();
        if !new_group {
            let old = source?;
            if let Change::Rename { .. } = self.change {
                if confirmed.base_url != old.base_url && confirmed.conditions.complete.is_some() {
                    return None;
                }
                for (next, prior) in confirmed.rows.iter_mut().zip(&old.rows) {
                    next.conditions
                        .address
                        .clone_from(&prior.conditions.address);
                }
                confirmed.base_url.clone_from(&old.base_url);
                confirmed
                    .conditions
                    .address
                    .clone_from(&old.conditions.address);
            }
            if let Change::Address { .. } = self.change {
                if confirmed.name != old.name && confirmed.conditions.complete.is_some() {
                    return None;
                }
                for (next, prior) in confirmed.rows.iter_mut().zip(&old.rows) {
                    next.conditions.rename.clone_from(&prior.conditions.rename);
                }
                confirmed.name.clone_from(&old.name);
                confirmed
                    .conditions
                    .rename
                    .clone_from(&old.conditions.rename);
            }
        }
        next.name.clone_from(&confirmed.name);
        next.url.clone_from(&confirmed.base_url);
        next.group.clone_from(id);
        next.id = confirmed
            .rows
            .first()
            .map_or_else(|| id.clone(), |r| r.id.clone());
        next.model = confirmed.rows.first().map(|r| r.model.clone());
        next.creating = false;
        // Only the commit may issue continuation conditions. Never substitute
        // the following read's tokens, even if it displays identical values.
        let mut basis = (*self.before).clone();
        basis.create.clear();
        for group in &mut basis.groups {
            group.conditions = Conditions::default();
            for row in &mut group.rows {
                row.conditions = Conditions::default();
            }
        }
        if let Some(slot) = basis.groups.iter_mut().find(|g| g.id == *id) {
            *slot = confirmed;
        } else {
            basis.groups.push(confirmed);
        }
        next.catalog = Some(Arc::new(basis));
        Some(if matches!(self.change, Change::AddModel { .. }) {
            Outcome::ModelAdded(Box::new(next))
        } else {
            Outcome::Confirmed(Box::new(next))
        })
    }
}
