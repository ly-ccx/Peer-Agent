//! One FIFO per LocalCoreClient, shared by windows and background reads.
//! An interrupted send leaves the request here. A later read cannot settle it.
use super::{ConnectionState, LocalCoreError, PeerRpcClient};
use peer_contract::{
    directory::*,
    responses::{Provider, ProviderDirectory},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use tokio::sync::Mutex as Lane;

pub(crate) type Queue = Arc<Lane<Sequence>>;

pub(super) fn queue(instance: u64) -> Queue {
    static LANES: OnceLock<Mutex<HashMap<u64, Weak<Lane<Sequence>>>>> = OnceLock::new();
    let mut lanes = LANES.get_or_init(Default::default).lock().unwrap();
    lanes.retain(|_, q| q.strong_count() != 0);
    if let Some(q) = lanes.get(&instance).and_then(Weak::upgrade) {
        return q;
    }
    let q = Queue::default();
    lanes.insert(instance, Arc::downgrade(&q));
    q
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    pub scope: String,
    pub actions: Vec<Action>,
    pub create: String,
    pub groups: Vec<DirectoryGroup>,
    pub disabled: HashSet<String>,
    // The legacy metadata map cannot represent original header order.
    pub unverified: HashSet<String>,
}

impl Catalog {
    pub fn group(&self, id: &str) -> Option<&DirectoryGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn allows(&self, action: Action) -> bool {
        self.actions.contains(&action)
    }

    // readForEdit also supplies selection stamps, enabled flags and labels.
    // Never use an empty-channel placeholder as a row or infer group coverage
    // from the first enabled model. Check each sibling, including disabled rows.
    pub(crate) fn align(&mut self, rows: &[Provider]) -> bool {
        let mut groups = HashSet::new();
        let mut ids = HashSet::new();
        let mut slugs = HashSet::new();
        let mut default = false;
        let mut refs = HashSet::from([self.create.clone()]);
        let mut providers = rows.iter();
        let mut valid = |c: &Conditions| {
            [&c.rename, &c.address, &c.complete]
                .into_iter()
                .flatten()
                .all(|s| reference(s) && refs.insert(s.clone()))
        };
        for group in &self.groups {
            if group.id.is_empty() || !groups.insert(&group.id) || !valid(&group.conditions) {
                return false;
            }
            for i in 0..group.rows.len().max(1) {
                let Some(p) = providers.next() else {
                    return false;
                };
                if p.group_id.as_ref() != Some(&group.id)
                    || p.channel_id.as_ref() != Some(&group.channel_id)
                    || p.name.as_deref().unwrap_or_default() != group.name
                    || p.base_url.as_deref().unwrap_or_default() != group.base_url
                    || p.auth_method.as_ref() != Some(&group.auth_method)
                {
                    return false;
                }
                if p.custom_headers_invalid == Some(true)
                    || p.custom_headers.as_ref().is_some_and(|h| h.len() > 1)
                {
                    self.unverified.insert(group.id.clone());
                }
                if let Some(row) = group.rows.get(i) {
                    if row.id.is_empty()
                        || row.model.trim().is_empty()
                        || !ids.insert(&row.id)
                        || !slugs.insert((&group.id, &row.model))
                        || (default && row.is_default)
                        || !valid(&row.conditions)
                        || p.id != row.id
                        || p.model.as_ref() != Some(&row.model)
                        || p.is_default.unwrap_or_default() != row.is_default
                    {
                        return false;
                    }
                    default |= row.is_default;
                    if p.enabled == Some(false) {
                        self.disabled.insert(row.id.clone());
                    }
                } else if p.id != group.id
                    || p.model.as_deref() != Some("")
                    || p.is_default != Some(false)
                    || p.models.as_ref().is_some_and(|m| !m.is_empty())
                {
                    return false;
                }
            }
        }
        providers.next().is_none()
    }
}

fn reference(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 64
}

pub struct Reading {
    pub selection: ProviderDirectory,
    pub catalog: Option<Arc<Catalog>>,
    pub uncertain: bool,
}

#[derive(Default)]
pub(crate) struct Sequence {
    generation: u64,
    scope: String,
    next: u32,
    actions: Vec<Action>,
    frozen: bool,
    pending: Option<DirectoryMutation>,
}

impl std::fmt::Debug for Sequence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sequence")
            .field("generation", &self.generation)
            .field("next", &self.next)
            .field("restricted", &self.restricted())
            .finish()
    }
}

impl Sequence {
    pub fn restricted(&self) -> bool {
        self.frozen || self.pending.is_some()
    }

    fn observe(&mut self, generation: u64, catalog: &Catalog, next: u32) {
        if self.generation != generation && !self.restricted() {
            self.generation = generation;
            self.scope.clone_from(&catalog.scope);
            self.next = next;
        }
        // Reads and writes share this FIFO. No locally issued operation can
        // account for a jump in either direction while a read owns it.
        if self.scope != catalog.scope || self.next != next || next == 0 {
            self.frozen = true;
        }
        self.actions.clone_from(&catalog.actions);
    }

    pub fn writable(&self, generation: u64, scope: &str) -> bool {
        !self.restricted()
            && self.generation == generation
            && self.scope == scope
            && !self.actions.is_empty()
    }

    pub fn begin(
        &mut self,
        generation: u64,
        scope: &str,
        target: String,
        change: Change,
    ) -> Option<DirectoryMutation> {
        if !self.writable(generation, scope)
            || !reference(&target)
            || !self.actions.contains(&change.action())
        {
            return None;
        }
        let request = DirectoryMutation {
            version: Version::V1,
            scope: scope.to_owned(),
            operation: self.next,
            target,
            change,
        };
        self.next = self.next.checked_add(1)?;
        self.pending = Some(request.clone());
        Some(request)
    }

    pub fn settle(&mut self, request: &DirectoryMutation) {
        if !self.frozen && self.pending.as_ref() == Some(request) {
            self.pending = None;
        }
    }

    pub async fn read(
        &mut self,
        rpc: &PeerRpcClient,
        generation: u64,
    ) -> Result<Reading, LocalCoreError> {
        self.actions.clear();
        let view = match rpc.inner().read_directory(generation).await {
            Ok(DirectoryView::Conditional {
                scope,
                next_operation,
                actions,
                create,
                groups,
                ..
            }) => {
                if !reference(&scope)
                    || !reference(&create)
                    || actions.is_empty()
                    || actions
                        .iter()
                        .enumerate()
                        .any(|(i, a)| actions[..i].contains(a))
                {
                    return Err(invalid());
                }
                Some((
                    Catalog {
                        scope,
                        actions,
                        create,
                        groups,
                        disabled: Default::default(),
                        unverified: Default::default(),
                    },
                    Some(next_operation),
                ))
            }
            Ok(DirectoryView::ReadOnly {
                reason: Reason::Denied,
                ..
            }) => {
                return Err(LocalCoreError::Rpc(peer_core_rpc::RpcError::unauthorized(
                    "Directory access denied",
                )));
            }
            Ok(DirectoryView::ReadOnly { groups, .. }) => Some((
                Catalog {
                    scope: String::new(),
                    actions: vec![],
                    create: String::new(),
                    groups,
                    disabled: Default::default(),
                    unverified: Default::default(),
                },
                None,
            )),
            Err(LocalCoreError::Rpc(e)) if e.code == -32601 => None,
            Err(e) => return Err(e),
        };
        let current =
            || matches!(rpc.state(), ConnectionState::Connected{generation:g,..} if g==generation);
        if !current() {
            return Err(LocalCoreError::Cancelled);
        }
        let selection = rpc
            .call::<peer_contract::registry::ProviderDirectoryRead>(&peer_contract::wire::Empty {})
            .await?;
        if !current() {
            return Err(LocalCoreError::Cancelled);
        }
        let catalog = if let Some((mut catalog, next)) = view {
            if !catalog.align(&selection.providers) {
                return Err(invalid());
            }
            next.map(|n| {
                self.observe(generation, &catalog, n);
                Arc::new(catalog)
            })
        } else {
            None
        };
        Ok(Reading {
            selection,
            catalog,
            uncertain: self.restricted(),
        })
    }
}

fn invalid() -> LocalCoreError {
    LocalCoreError::Protocol {
        message: "Inconsistent provider directory".into(),
    }
}

impl PeerRpcClient {
    pub(crate) async fn read_providers(&self, generation: u64) -> Result<Reading, LocalCoreError> {
        self.directory.lock().await.read(self, generation).await
    }
}
