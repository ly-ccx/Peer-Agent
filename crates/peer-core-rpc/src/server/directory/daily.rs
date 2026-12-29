//! ADR 183 §7. Only the verified, live macOS connection can use its original
//! conditions. No permission is installed from request parameters or flags.
use super::*;
use crate::server::PeerHub;
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
};

pub(super) const ACTIONS: &[Action] = &[Action::Rename, Action::AddModel, Action::RemoveRow];

#[derive(Clone)]
pub(crate) struct ModelClient {
    home: PathBuf,
    hub: Weak<PeerHub>,
    client: u64,
    connection: Uuid,
}

impl ModelClient {
    pub(crate) fn current(&self) -> bool {
        self.hub
            .upgrade()
            .is_some_and(|hub| hub.has_scoped_input(self.client))
    }
}
impl ServerContext {
    /// The handshake verified the bundle and negotiated scoped desktop input.
    /// Independent credential/config writes still need their own exact intent.
    pub(crate) fn model_client(&self) -> Option<ModelClient> {
        self.desktop_submission_current().then(
            || ModelClient {
                home: self.config.data_home.clone(),
                hub: Arc::downgrade(self.hub()),
                client: self.client_id(),
                connection: self.edit_scope,
            },
        )
    }
}

impl WriteScope for ModelClient {
    fn home(&self) -> &Path {
        &self.home
    }
    fn authority(&self, connection: Uuid) -> Result<u64, Reason> {
        if connection != self.connection || !self.current() {
            return Err(Reason::Denied);
        }
        Ok(self.client)
    }
    fn empty_vault(&self) -> bool {
        false
    }
    fn desktop(&self) -> Option<Uuid> {
        Some(self.connection)
    }
}

impl Directory {
    pub(super) fn admit_desktop(
        &self,
        ctx: &ServerContext,
        caller: &Caller,
    ) -> Result<(), RpcError> {
        let Some(desktop) = ctx.model_client() else {
            return Ok(());
        };
        let denied = || RpcError::invalid_request("DIRECTORY_READ_FAILED");
        caller.live().map_err(|_| denied())?;
        let mut lock = self.0.lock().map_err(|_| denied())?;
        if lock.is_some() {
            return Ok(());
        }
        let original = ModelConfigStore::new(desktop.home())
            .read_existing()
            .map_err(|_| denied())?;
        project(&original.value).map_err(|_| denied())?;
        desktop.authority(caller.connection).map_err(|_| denied())?;
        *lock = Some(Owner {
            access: Box::new(desktop),
            revision: original.source_revision,
            sessions: HashMap::new(),
            frozen: false,
        });
        Ok(())
    }
}

impl ModelClient {
    /// A config snapshot owns model identity. Only the account service owns
    /// sign-in state. A stale expiry hint never authorizes or prevents a send.
    pub(crate) async fn project_accounts(
        &self,
        view: &mut Value,
        revision: &str,
        cancel: &CancellationToken,
    ) -> Result<(), RpcError> {
        use peer_runtime::model_auth::{status, subscription_state};
        let changed = || RpcError::invalid_request("MODEL_TARGET_CHANGED");
        let mut states = HashMap::new();
        for row in view["providers"].as_array_mut().ok_or_else(changed)? {
            if row["authMethod"].as_str().and_then(crate::subscription::flow).is_none() {
                continue;
            }
            let id = row["groupId"].as_str().ok_or_else(changed)?.to_owned();
            if !states.contains_key(&id) {
                if !self.current() {
                    return Err(changed());
                }
                let account = status(&self.home, &id, cancel).await.ok();
                states.insert(id.clone(), subscription_state(account.as_ref()));
            }
            let login = states[&id];
            row["oauthStatus"] = serde_json::json!({"status": login});
            row["apiKeyConfigured"] = Value::Bool(login == "connected");
        }
        if !states.is_empty()
            && (!self.current()
                || cancel.is_cancelled()
                || ModelConfigStore::new(&self.home)
                    .read_existing()
                    .map_err(|_| changed())?
                    .source_revision
                    != revision)
        {
            return Err(changed());
        }
        Ok(())
    }

    pub(crate) async fn selection_login(
        &self,
        p: &peer_contract::params::ProviderSelection,
        scope: Uuid,
        cancel: &CancellationToken,
    ) -> Result<Option<peer_protocol::ModelAccountStatus>, RpcError> {
        let changed = || RpcError::invalid_request("MODEL_TARGET_CHANGED");
        let (view, _) = crud::edit_directory(&self.home, scope).map_err(|_| changed())?;
        if !self.current() || view["conditions"][&p.id]["complete"] != p.expected {
            return Err(changed());
        }
        let selected = view["providers"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|r| r["groupId"] == p.group_id && r["id"] == p.id)
            })
            .ok_or_else(changed)?;
        if selected["authMethod"].as_str().and_then(crate::subscription::flow).is_none() {
            return Ok(None);
        }
        let state = peer_runtime::model_auth::status(&self.home, &p.group_id, cancel)
            .await
            .map_err(|_| changed())?;
        Ok(Some(state))
    }
}
