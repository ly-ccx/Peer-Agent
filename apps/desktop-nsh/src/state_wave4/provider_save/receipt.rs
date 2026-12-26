//! Verify the whole business delta. Cross-group physical order is private to
//! Core. A successor must be the first remaining row of its group and match
//! both the global receipt and the independent post-commit projection.
use super::intent::Intent;
use crate::rpc::directory::Catalog;
use peer_contract::directory::*;
use std::collections::HashSet;

impl Intent {
    pub(super) fn verify_delta(
        &self,
        effects: &Effects,
        after: &Catalog,
        expected: &mut Option<DirectoryGroup>,
    ) -> Option<()> {
        let old = &self.before.groups;
        let removed = effects.removed.iter().collect::<HashSet<_>>();
        let defaults = |groups: &[DirectoryGroup]| {
            groups
                .iter()
                .flat_map(|g| &g.rows)
                .filter(|r| r.is_default)
                .map(|r| r.id.clone())
                .collect::<Vec<_>>()
        };
        let prior = defaults(old);
        if prior.len() > 1
            || effects.defaults.len() > 1
            || effects.defaults != defaults(&after.groups)
            || effects.defaults.iter().any(|id| removed.contains(id))
        {
            return None;
        }
        let mut changed = match &self.change {
            Change::Rename { .. } | Change::Address { .. } | Change::EditChannel { .. } => self
                .before
                .group(&self.group)?
                .rows
                .iter()
                .map(|r| r.id.clone())
                .collect(),
            Change::ChangeModel { .. } => vec![self.row.clone()?],
            _ => vec![],
        };
        if prior.iter().any(|r| removed.contains(r)) {
            let mut candidates = old
                .iter()
                .filter_map(|g| g.rows.iter().find(|r| !removed.contains(&r.id)));
            match effects.defaults.as_slice() {
                [] if candidates.next().is_none() => {}
                [next] if !after.disabled.contains(next) && candidates.any(|r| r.id == *next) => {
                    changed.push(next.clone())
                }
                _ => return None,
            }
        } else if old.iter().all(|g| g.rows.is_empty()) {
            if effects.defaults != effects.added {
                return None;
            }
        } else if prior != effects.defaults {
            return None;
        }
        if changed != effects.changed {
            return None;
        }
        let set_default = |g: &mut DirectoryGroup| {
            for r in &mut g.rows {
                r.is_default = effects.defaults.contains(&r.id)
            }
        };
        if let Some(group) = expected {
            set_default(group)
        }
        if self
            .before
            .disabled
            .iter()
            .filter(|id| !removed.contains(*id))
            .any(|id| !after.disabled.contains(id))
            || after
                .disabled
                .iter()
                .any(|id| !self.before.disabled.contains(id))
        {
            return None;
        }

        // A complete action freezes the full source. Include the source side
        // of a copy and the other groups of a cascading delete.
        if !matches!(self.change, Change::Rename { .. } | Change::Address { .. }) {
            let mut rest = after.groups.iter().filter(|g| g.id != effects.group_id);
            for group in old.iter().filter(|g| g.id != effects.group_id) {
                let mut want = group.clone();
                set_default(&mut want);
                if !same_group(&want, rest.next()?) {
                    return None;
                }
            }
            if rest.next().is_some() {
                return None;
            }
        }
        match (
            expected.as_ref(),
            effects.group.as_ref(),
            after.group(&effects.group_id),
        ) {
            (None, None, None) => Some(()),
            (Some(want), Some(reply), Some(actual))
                if same_group(want, reply)
                    && same_group(want, actual)
                    && self.valid_continuation(reply) =>
            {
                Some(())
            }
            _ => None,
        }
    }

    fn valid_continuation(&self, reply: &DirectoryGroup) -> bool {
        let rename = matches!(self.change, Change::Rename { .. });
        let address = matches!(self.change, Change::Address { .. });
        let full = reply.conditions.complete.is_some();
        if !full && !rename && !address {
            return false;
        }
        let mut refs = HashSet::from([self.before.create.as_str()]);
        for g in &self.before.groups {
            for c in conditions(g) {
                refs.extend(
                    [
                        c.complete.as_deref(),
                        c.rename.as_deref(),
                        c.address.as_deref(),
                    ]
                    .into_iter()
                    .flatten(),
                );
            }
        }
        conditions(reply).all(|c| {
            c.rename.is_some() != address
                && c.address.is_some() != rename
                && c.complete.is_some() == full
                && [&c.complete, &c.rename, &c.address]
                    .into_iter()
                    .flatten()
                    .all(|s| !s.trim().is_empty() && s.len() <= 64 && refs.insert(s.as_str()))
        })
    }
}

fn conditions(g: &DirectoryGroup) -> impl Iterator<Item = &Conditions> {
    std::iter::once(&g.conditions).chain(g.rows.iter().map(|r| &r.conditions))
}

fn same_group(a: &DirectoryGroup, b: &DirectoryGroup) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.channel_id == b.channel_id
        && a.base_url == b.base_url
        && a.auth_method == b.auth_method
        && a.rows.len() == b.rows.len()
        && a.rows
            .iter()
            .zip(&b.rows)
            .all(|(x, y)| x.id == y.id && x.model == y.model && x.is_default == y.is_default)
}
