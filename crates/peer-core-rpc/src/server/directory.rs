//! Single admission owner, shared by every local connection to a Core.
//! Normal builds require an isolated root. The signed daily candidate has a
//! narrower metadata-only scope. It never claims exclusion of outside writers.
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
mod daily;
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
pub(crate) use daily::ModelClient;
pub(crate) enum DedicatedEdit {
    DefaultModel,
    ChannelBudget,
    PriceBackfill,
}
use super::{RpcError, ServerContext};
use peer_protocol::directory::*;
use peer_runtime::{
    CancellationToken,
    model_config::{
        crud,
        directory::{Target, credential_free, plan, project},
    },
};
use peer_store::{ModelConfigStore, StoreError};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(super) fn handles(method: &str) -> bool {
    peer_protocol::directory::handles(method)
        || matches!(
            method,
            peer_contract::registry::PROVIDER_SELECT
                | peer_contract::registry::CLASSIC_USAGE_SAVE_CHANNEL_BUDGET
                | "classic.llm.pricing.backfill"
        )
}
const MAX_REFS: usize = 32_768;
const MAX_SESSIONS: usize = 128;
const ACTIONS: &[Action] = &[
    Action::Rename,
    Action::Address,
    Action::EditChannel,
    Action::ChangeModel,
    Action::AddModel,
    Action::Create,
    Action::RemoveRow,
    Action::RemoveGroup,
    Action::CopyNew,
    Action::CopyRow,
];

impl DedicatedEdit {
    fn matches_original(&self, before: &Value, after: &Value) -> bool {
        let (list, field) = match self {
            Self::DefaultModel => ("models", "isDefault"),
            Self::ChannelBudget => ("channels", "spendBudget"),
            Self::PriceBackfill => return false,
        };
        let mut allowed = before.clone();
        let (Some(rows), Some(new)) = (allowed[list].as_array_mut(), after[list].as_array()) else {
            return false;
        };
        let mut count = 0;
        for (row, replacement) in rows.iter_mut().zip(new) {
            if row.get(field) != replacement.get(field) {
                let Some(value) = replacement.get(field) else {
                    return false;
                };
                row[field] = value.clone();
                count += 1;
            }
        }
        allowed == *after
            && count
                <= if matches!(self, Self::DefaultModel) {
                    2
                } else {
                    1
                }
    }
}

// General edits require a proven empty credential domain. Signed desktop
// metadata edits use only the restricted planner and the original connection.
trait WriteScope: Send + Sync {
    fn desktop(&self) -> Option<Uuid> {
        None
    }
    fn home(&self) -> &Path;
    fn authority(&self, connection: Uuid) -> Result<u64, Reason>;
    fn empty_vault(&self) -> bool;
}
#[derive(Default)]
pub(super) struct Directory(Mutex<Option<Owner>>);
struct Owner {
    access: Box<dyn WriteScope>,
    revision: String,
    sessions: HashMap<Uuid, Session>,
    frozen: bool,
}
struct Session {
    scope: String,
    authority: u64,
    next: u32,
    refs: HashMap<String, Reference>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Domain {
    Complete,
    Rename,
    Address,
}
struct Reference {
    target: Target,
    domain: Domain,
    // Only references issued from the entire current source may continue
    // a multi-field baseline. Sibling concurrency does not refresh it.
    full: bool,
}
fn fresh() -> String {
    Uuid::new_v4().to_string()
}
impl Session {
    fn bind(&mut self, target: Target, domain: Domain, full: bool) -> String {
        let key = fresh();
        self.refs.insert(
            key.clone(),
            Reference {
                target,
                domain,
                full,
            },
        );
        key
    }
    fn conditions(&mut self, target: Target, full: bool, leaf: Option<Domain>) -> Conditions {
        Conditions {
            complete: full.then(|| self.bind(target.clone(), Domain::Complete, true)),
            rename: (leaf != Some(Domain::Address))
                .then(|| self.bind(target.clone(), Domain::Rename, full)),
            address: (leaf != Some(Domain::Rename))
                .then(|| self.bind(target, Domain::Address, full)),
        }
    }
    fn issue(&mut self, g: &mut DirectoryGroup, full: bool, leaf: Option<Domain>) {
        g.conditions = self.conditions(Target::Group(g.id.clone()), full, leaf);
        for row in &mut g.rows {
            row.conditions = self.conditions(
                Target::Row {
                    group: g.id.clone(),
                    id: row.id.clone(),
                },
                full,
                leaf,
            );
        }
    }
    fn resolve(&self, key: &str, domain: Domain) -> Result<&Reference, Reason> {
        self.refs
            .get(key)
            .filter(|r| r.domain == domain)
            .ok_or(Reason::Stale)
    }
}
struct Caller<'a> {
    home: &'a Path,
    connection: Uuid,
    stop: &'a CancellationToken,
    deadline: Instant,
}
impl Caller<'_> {
    fn live(&self) -> Result<(), Reason> {
        if self.stop.is_cancelled() || Instant::now() >= self.deadline {
            Err(Reason::Cancelled)
        } else {
            Ok(())
        }
    }
}
impl Owner {
    fn freeze(&mut self) {
        self.frozen = true;
        self.sessions.clear();
    }
    fn authority(&self, c: &Caller) -> Result<u64, Reason> {
        c.live()?;
        if self.frozen || self.access.home() != c.home {
            return Err(Reason::IsolationRequired);
        }
        self.access.authority(c.connection)
    }
    fn validate(&self, c: &Caller, authority: u64) -> Result<(), Reason> {
        if self.authority(c)? != authority {
            return Err(Reason::Denied);
        }
        if self.access.desktop().is_none() && !self.access.empty_vault() {
            return Err(Reason::CredentialsUnproven);
        }
        Ok(())
    }
    fn count(&self) -> usize {
        self.sessions.values().map(|s| s.refs.len()).sum()
    }
    fn consume(&mut self, c: &Caller, req: &DirectoryMutation) -> Result<u64, Reason> {
        let s = self.sessions.get_mut(&c.connection).ok_or(Reason::Stale)?;
        if s.scope != req.scope {
            return Err(Reason::Stale);
        }
        if req.operation != s.next || s.next == u32::MAX {
            if req.operation >= s.next {
                self.sessions.remove(&c.connection);
            }
            return Err(Reason::Sequence);
        }
        s.next += 1;
        Ok(s.authority)
    }
    fn begin(
        &mut self,
        c: &Caller,
        authority: u64,
    ) -> Result<peer_store::ModelConfigTransaction, Reason> {
        self.validate(c, authority)?;
        let guard = ModelConfigStore::new(c.home)
            .begin(Duration::ZERO, None)
            .map_err(|err| {
                if matches!(err, StoreError::LockBusy) {
                    Reason::Busy
                } else {
                    self.freeze();
                    Reason::Unavailable
                }
            })?;
        let snap = guard.snapshot();
        self.validate(c, authority)?;
        if snap.source_revision != self.revision {
            self.freeze();
            return Err(Reason::Stale);
        }
        Ok(guard)
    }
    fn commit(
        &mut self,
        c: &Caller,
        authority: u64,
        guard: peer_store::ModelConfigTransaction,
        document: &Value,
    ) -> Result<Option<peer_store::ModelConfigSnapshot>, Reason> {
        self.validate(c, authority)?;
        let stored = match guard.commit_checked(&self.revision, document, None, || {
            self.validate(c, authority)
                .map_err(|_| StoreError::Cancelled)
        }) {
            Ok(stored) => stored,
            Err(StoreError::InvalidInput) => return Err(Reason::Invalid),
            Err(StoreError::Cancelled) => {
                return Err(self
                    .validate(c, authority)
                    .err()
                    .unwrap_or(Reason::Cancelled));
            }
            Err(StoreError::CommitUncertain) => {
                self.freeze();
                return Ok(None);
            }
            Err(_) => {
                self.freeze();
                return Err(Reason::Unavailable);
            }
        };
        Ok(Some(stored))
    }
    fn execute(&mut self, c: &Caller, req: &DirectoryMutation) -> Result<Outcome, Reason> {
        let authority = self.consume(c, req)?;
        let guard = self.begin(c, authority)?;
        let snap = guard.snapshot();
        let session = self.sessions.get(&c.connection).ok_or(Reason::Stale)?;
        let domain = match req.change {
            Change::Rename { .. } => Domain::Rename,
            Change::Address { .. } => Domain::Address,
            Change::Compensate {} => return Err(Reason::Unsupported),
            _ => Domain::Complete,
        };
        let original = session.resolve(&req.target, domain)?;
        let dest = if let Change::CopyRow { destination } = &req.change {
            Some(&session.resolve(destination, Domain::Complete)?.target)
        } else {
            None
        };
        let proposed = if self.access.desktop().is_some() {
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            {
                if !daily::ACTIONS.contains(&req.change.action()) {
                    return Err(Reason::Unsupported);
                }
                peer_runtime::model_config::directory::plan_existing(
                    &snap.value,
                    &original.target,
                    &req.change,
                )?
            }
            #[cfg(not(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            )))]
            return Err(Reason::Denied);
        } else {
            plan(&snap.value, &original.target, dest, &req.change)?
        };
        let Some(mut expected) = proposed else {
            guard.finish().map_err(|_| {
                self.freeze();
                Reason::Unavailable
            })?;
            return Ok(Outcome::Unchanged {});
        };
        let full = original.full;
        let needed = expected
            .effects
            .group
            .as_ref()
            .map_or(0, |g| 3 * (1 + g.rows.len()));
        if needed > MAX_REFS {
            return Err(Reason::Incomplete);
        }
        let Some(stored) = self.commit(c, authority, guard, &expected.document)? else {
            return Ok(Outcome::Unknown {
                reason: Reason::Unavailable,
            });
        };
        // commit consumed the model lock. Continue solely from its verified
        // snapshot, still within the single owner, never from a later read.
        let gid = &expected.effects.group_id;
        let Ok(groups) = project(&stored.value) else {
            self.freeze();
            return Ok(Outcome::Unknown {
                reason: Reason::Incomplete,
            });
        };
        let group = groups.into_iter().find(|g| g.id == *gid);
        if group != expected.effects.group || self.validate(c, authority).is_err() {
            self.freeze();
            return Ok(Outcome::Unknown {
                reason: Reason::Unavailable,
            });
        }
        self.revision = stored.source_revision;
        expected.effects.group = group;
        for session in self.sessions.values_mut() {
            session.refs.retain(|_, r| {
                r.full = false;
                domain != Domain::Complete
                    && r.domain != Domain::Complete
                    && (r.target.group() != Some(gid) || r.domain != domain)
            });
        }
        if self.count() + needed > MAX_REFS {
            for session in self.sessions.values_mut() {
                session.refs.clear()
            }
        }
        if let Some(g) = expected.effects.group.as_mut()
            && let Some(session) = self.sessions.get_mut(&c.connection)
        {
            session.issue(g, full, (domain != Domain::Complete).then_some(domain));
        }
        crud::invalidate_account_usage_revision(c.home, gid);
        Ok(Outcome::Committed {
            effects: Box::new(expected.effects),
        })
    }
}
impl Directory {
    pub(super) fn disconnect(&self, connection: Uuid) {
        if let Ok(mut lock) = self.0.lock()
            && let Some(owner) = lock.as_mut()
        {
            owner.sessions.remove(&connection);
            if owner.access.desktop() == Some(connection) {
                *lock = None;
            }
        }
    }
    pub(super) fn freeze(&self) {
        if let Ok(mut lock) = self.0.lock()
            && let Some(owner) = lock.as_mut()
        {
            owner.freeze();
        }
    }
    fn read(&self, c: &Caller) -> Result<DirectoryView, Reason> {
        let mut lock = self.0.lock().map_err(|_| Reason::Unavailable)?;
        c.live()?;
        if let Some(o) = lock.as_mut() {
            if o.access.home() != c.home {
                o.freeze();
                return Err(Reason::Denied);
            }
            if o.access.desktop().is_some_and(|id| id != c.connection) {
                return Err(Reason::Denied);
            }
            if let Err(reason) = o.access.authority(c.connection) {
                o.freeze();
                return Err(reason);
            }
        }
        let snap = ModelConfigStore::new(c.home).read_existing().map_err(|_| {
            if let Some(o) = lock.as_mut() {
                o.freeze()
            }
            Reason::Unavailable
        })?;
        let mut groups = project(&snap.value).inspect_err(|_| {
            if let Some(o) = lock.as_mut() {
                o.freeze();
            }
        })?;
        let version = Version::V1;
        c.live()?;
        let Some(o) = lock.as_mut() else {
            return Ok(DirectoryView::ReadOnly {
                version,
                reason: Reason::IsolationRequired,
                groups,
            });
        };
        if o.revision != snap.source_revision {
            o.freeze()
        }
        if o.frozen {
            return Ok(DirectoryView::ReadOnly {
                version,
                reason: Reason::IsolationRequired,
                groups,
            });
        }
        let authority = o.authority(c)?;
        if o.access.desktop().is_none()
            && (!o.access.empty_vault() || !credential_free(&snap.value))
        {
            o.freeze();
            return Ok(DirectoryView::ReadOnly {
                version,
                reason: Reason::CredentialsUnproven,
                groups,
            });
        }
        let needed = 1 + groups.iter().map(|g| 3 * (1 + g.rows.len())).sum::<usize>();
        if needed > MAX_REFS
            || (o.sessions.len() >= MAX_SESSIONS && !o.sessions.contains_key(&c.connection))
        {
            return Err(Reason::Busy);
        }
        if o.count() + needed > MAX_REFS {
            for s in o.sessions.values_mut() {
                s.refs.clear()
            }
        }
        if o.sessions
            .get(&c.connection)
            .is_some_and(|s| s.authority != authority)
        {
            o.sessions.remove(&c.connection);
        }
        let s = o.sessions.entry(c.connection).or_insert_with(|| Session {
            scope: fresh(),
            authority,
            next: 1,
            refs: HashMap::new(),
        });
        for g in &mut groups {
            s.issue(g, true, None);
        }
        Ok(DirectoryView::Conditional {
            version,
            scope: s.scope.clone(),
            next_operation: s.next,
            actions: {
                #[cfg(all(
                    feature = "local-daily",
                    target_os = "macos",
                    not(feature = "local-acceptance")
                ))]
                if o.access.desktop().is_some() {
                    daily::ACTIONS.to_vec()
                } else {
                    ACTIONS.to_vec()
                }
                #[cfg(not(all(
                    feature = "local-daily",
                    target_os = "macos",
                    not(feature = "local-acceptance")
                )))]
                ACTIONS.to_vec()
            },
            create: s.bind(Target::New, Domain::Complete, true),
            groups,
        })
    }
    fn mutate(&self, c: &Caller, req: &DirectoryMutation) -> DirectoryResult {
        let result = self
            .0
            .lock()
            .map_err(|_| Reason::Unavailable)
            .and_then(|mut lock| {
                let o = lock.as_mut().ok_or(Reason::IsolationRequired)?;
                let res = o.execute(c, req);
                if matches!(
                    res,
                    Err(Reason::Denied | Reason::CredentialsUnproven | Reason::IsolationRequired)
                ) {
                    o.freeze()
                }
                res
            });
        DirectoryResult {
            version: req.version,
            scope: req.scope.clone(),
            operation: req.operation,
            target: req.target.clone(),
            action: req.change.action(),
            outcome: result.unwrap_or_else(|reason| Outcome::Rejected { reason }),
        }
    }
}
impl ServerContext {
    /// Existing default and budget methods keep their own precise
    /// conditions. They have no general-purpose directory mutation authority.
    pub(crate) fn dedicated_directory_edit(
        &self,
        kind: DedicatedEdit,
        stop: &CancellationToken,
        deadline: Instant,
        prepare: impl FnOnce(&peer_store::ModelConfigSnapshot) -> Result<Value, RpcError>,
    ) -> Result<(peer_store::ModelConfigSnapshot, bool), RpcError> {
        let unavailable = || RpcError::invalid_request("DIRECTORY_ISOLATION_REQUIRED");
        let mut lock = self.engine.directory.0.lock().map_err(|_| unavailable())?;
        let owner = lock.as_mut().ok_or_else(unavailable)?;
        let c = Caller {
            home: &self.config.data_home,
            connection: self.edit_scope,
            stop,
            deadline,
        };
        let authority = owner.authority(&c).map_err(|_| unavailable())?;
        let guard = owner.begin(&c, authority).map_err(|_| unavailable())?;
        let snap = guard.snapshot();
        project(&snap.value).map_err(|_| unavailable())?;
        let daily = owner.access.desktop().is_some();
        if (daily && matches!(kind, DedicatedEdit::PriceBackfill))
            || (!daily && !credential_free(&snap.value))
        {
            return Err(unavailable());
        }
        let doc = prepare(snap)?;
        if daily && !kind.matches_original(&snap.value, &doc) {
            return Err(unavailable());
        }
        if doc == snap.value {
            let unchanged = peer_store::ModelConfigSnapshot {
                source_revision: snap.source_revision.clone(),
                value: doc,
            };
            guard.finish().map_err(|_| unavailable())?;
            return Ok((unchanged, false));
        }
        project(&doc).map_err(|_| unavailable())?;
        let Some(stored) = owner
            .commit(&c, authority, guard, &doc)
            .map_err(|_| unavailable())?
        else {
            return Err(RpcError::internal_error("DIRECTORY_COMMIT_UNKNOWN"));
        };
        if owner.validate(&c, authority).is_err() {
            owner.freeze();
            self.input_prediction().preempt();
            return Err(RpcError::internal_error("DIRECTORY_COMMIT_UNKNOWN"));
        }
        owner.revision = stored.source_revision.clone();
        for session in owner.sessions.values_mut() {
            session.refs.clear();
        }
        self.input_prediction().preempt();
        Ok((stored, true))
    }
    pub(crate) fn freeze_directory(&self) {
        self.engine.directory.freeze();
        self.input_prediction().preempt();
    }
    pub(crate) async fn directory_rpc(
        &self,
        method: &str,
        input: Value,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Value, RpcError> {
        let caller = Caller {
            home: &self.config.data_home,
            connection: self.edit_scope,
            stop: cancel,
            deadline,
        };
        let invalid = || RpcError::invalid_params("INVALID_DIRECTORY_REQUEST");
        if !peer_protocol::directory::request(method, &input) {
            return Err(invalid());
        }
        let service = &self.engine.directory;
        let value = if method == peer_contract::registry::READ_DIRECTORY {
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            service.admit_desktop(self, &caller)?;
            let view = service.read(&caller).map_err(|reason| RpcError {
                code: if reason == Reason::Denied {
                    -32003
                } else {
                    -32603
                },
                message: "DIRECTORY_READ_FAILED".into(),
                data: Some(serde_json::json!({"reason":reason})),
            })?;
            serde_json::to_value(view)
        } else {
            let req = serde_json::from_value(input).map_err(|_| invalid())?;
            let res = service.mutate(&caller, &req);
            if matches!(
                res.outcome,
                Outcome::Committed { .. } | Outcome::Unknown { .. } | Outcome::Partial { .. }
            ) {
                self.input_prediction().preempt();
            }
            if let Outcome::Committed { effects } = &res.outcome {
                let _ = self
                    .hub()
                    .emit::<peer_contract::registry::LlmProvidersChanged>(
                        peer_contract::events::ProvidersChanged {
                            reason: "directory".into(),
                            id: Some(effects.group_id.clone()),
                            provider_id: None,
                            updated: None,
                            refreshed: None,
                        },
                    )
                    .await;
            }
            serde_json::to_value(res)
        };
        value.map_err(|_| RpcError::internal_error("DIRECTORY_RESPONSE_UNAVAILABLE"))
    }
}
#[cfg(any(test, feature = "test-fixtures"))]
mod isolated;
#[cfg(feature = "test-fixtures")]
pub use isolated::isolated_model_edits;
#[cfg(test)]
mod tests;
