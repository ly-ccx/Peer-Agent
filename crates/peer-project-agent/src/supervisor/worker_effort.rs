//! The desktop controls only a future Worker's reasoning effort. Identity,
//! runtime selection and authorization of the current attempt remain frozen.
use super::{NativeModel, SessionSupervisor, ProjectError, checkpoint::worker_store};
use peer_contract::worker_delivery::{SetWorkerEffortRequest, WorkerEffortView};
use peer_protocol::runtime_harness::{WorkerRuntimeSpec};
use peer_runtime::manifest::RuntimeInstanceStore;
use peer_store::matter::{MatterQuery, MatterStoreError, v10::WorkerEffortPreference};
use serde_json::{Value, json};

fn stale() -> ProjectError {
    ProjectError::code("session_state_changed")
}
fn unavailable() -> ProjectError {
    ProjectError::code("runtime_effort_unavailable")
}

struct Target<'a> {
    workspace: &'a str,
    session: &'a str,
    plan: &'a str,
    matter: bool,
    epoch: u64,
    generation: &'a str,
    fingerprint: &'a str,
    key: String,
    instance: &'a str,
    model: String,
    current: Option<String>,
}
fn token(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}
impl<'a> Target<'a> {
    fn from_plan(p: &'a Value) -> Option<Self> {
        let o = &p["delegationOrigin"];
        if o["supersededBy"].is_string()
            || o["coordinationBinding"].is_object()
            || o["runtimeOutcome"] == "unknown"
            || p["status"] == "cancelled"
        {
            return None;
        }
        let workspace = token(&o["workspaceId"])?;
        let session = token(&o["sessionId"])?;
        let plan = token(&p["planId"])?;
        let generation = token(&o["executionGeneration"])?;
        let selection = &o["workerRuntimeSelection"];
        let binding = &selection["binding"];
        let fingerprint = token(&selection["fingerprint"])?;
        let instance = token(&binding["instanceId"])?;
        let worker = &o["modelSelection"]["worker"];
        let peer = binding["kind"] == "peer";
        let model =
            if peer && let Some(frozen) = super::worker_selection::frozen_worker_selection(o) {
                format!(
                    "{}::{}",
                    token(&frozen["providerId"])?,
                    token(&frozen["modelId"])?
                )
            } else {
                token(&binding["model"])?.to_owned()
            };
        let live = crate::session_projection::frozen_runtime_identity(p);
        if let Some(id) = live
            && (id["runtimeInstanceId"] != instance
                || id["instanceConfigFingerprint"]
                    .as_str()
                    .is_some_and(|f| f != fingerprint)
                || (!peer && id["model"].is_string() && id["model"] != model))
        {
            return None;
        }
        let current = live
            .and_then(|id| token(&id["effort"]))
            .or_else(|| token(&binding["effort"]))
            .or_else(|| token(&worker["reasoningEffort"]))
            .map(str::to_owned);
        let key = crate::sha256_json(&json!([
            workspace,
            session,
            plan,
            o["matterId"],
            instance,
            model,
            fingerprint
        ]));
        Some(Self {
            workspace,
            session,
            plan,
            matter: o["matterId"].is_string(),
            epoch: o["followUpEpoch"].as_u64().unwrap_or(0),
            key,
            instance,
            model,
            current,
            fingerprint,
            generation,
        })
    }
    fn read(
        &self,
        supervisor: &SessionSupervisor,
    ) -> Result<Option<WorkerEffortPreference>, ProjectError> {
        worker_store(&supervisor.data_home)
            .query(self.workspace, MatterQuery::worker_effort(self.key.clone()))
            .map(Option::flatten)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))
    }
    fn request_key(&self) -> String {
        crate::sha256_json(&json!([self.key, self.generation, self.epoch]))
    }
    fn view(&self, saved: Option<WorkerEffortPreference>) -> WorkerEffortView {
        WorkerEffortView {
            key: self.request_key(),
            instance_id: self.instance.into(),
            model_id: self.model.clone(),
            current_effort: self.current.clone(),
            revision: saved.as_ref().map_or(0, |s| s.revision),
            next_effort: saved.map(|s| s.effort),
        }
    }
    fn matches(&self, req: &SetWorkerEffortRequest) -> bool {
        req.workspace_id == self.workspace
            && req.session_id == self.session
            && req.follow_up_epoch == self.epoch
            && req.expected_key == self.request_key()
    }
    fn specification(&self, effort: &str) -> WorkerRuntimeSpec {
        WorkerRuntimeSpec {
            instance_id: self.instance.into(),
            model: Some(self.model.clone()),
            effort: Some(effort.into()),
        }
    }
}

impl SessionSupervisor {
    pub(crate) fn worker_effort_view(
        &self,
        plan: &Value,
    ) -> Result<Option<WorkerEffortView>, ProjectError> {
        if crate::session_projection::frozen_runtime_identity(plan).is_none() {
            return Ok(None);
        }
        let Some(target) = Target::from_plan(plan) else {
            return Ok(None);
        };
        Ok(Some(target.view(target.read(self)?)))
    }

    pub fn set_worker_effort(
        &self,
        req: &SetWorkerEffortRequest,
        ensure_writer: impl FnOnce(&str) -> bool,
    ) -> Result<WorkerEffortView, ProjectError> {
        if req.effort.is_empty()
            || req.effort.len() > 96
            || req.effort.trim() != req.effort
            || req.session_id.is_empty()
            || req.expected_key.len() != 64
        {
            return Err(unavailable());
        }
        let plan = self
            .find_plan_by_session(&req.workspace_id, &req.session_id)
            .ok_or_else(stale)?;
        self.authorize_plan(&plan)?;
        crate::session_projection::frozen_runtime_identity(&plan).ok_or_else(stale)?;
        let target = Target::from_plan(&plan)
            .filter(|t| t.matches(req))
            .ok_or_else(stale)?;
        let profile = self
            .profiles
            .read_strict(target.workspace)?
            .filter(|p| p.is_active())
            .ok_or_else(stale)?;
        // Only a validated, active session may ask the host for its writer.
        // Acquire before driver discovery and outside the session lock. The
        // store still checks the writer fence at commit.
        if !ensure_writer(target.workspace) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let spec = target.specification(&req.effort);
        // Never hold session or SQLite locks during driver discovery.
        let (state, revision) =
            crate::subagent_roster::inspect_worker_spec(&self.data_home, &profile, &spec).map_err(
                |e| {
                    if e.code == "ROSTER_MODEL_INVALID" {
                        unavailable()
                    } else {
                        e
                    }
                },
            )?;
        if !matches!(state, "ready" | "connected") {
            return Err(unavailable());
        }
        let _guard = self.transition_lock()?;
        let fresh = self.read_plan(target.plan)?;
        self.authorize_plan(&fresh)?;
        crate::session_projection::frozen_runtime_identity(&fresh).ok_or_else(stale)?;
        let target = Target::from_plan(&fresh)
            .filter(|t| t.matches(req))
            .ok_or_else(stale)?;
        let (_, instance) = RuntimeInstanceStore::new(&self.data_home)
            .freeze_worker(Some(&spec), None)
            .map_err(|e| ProjectError::code(e.code))?;
        let now = self
            .profiles
            .read_strict(target.workspace)?
            .ok_or_else(stale)?;
        if !now.is_active()
            || now.registration_id != profile.registration_id
            || now.model_policy != profile.model_policy
            || instance.revision != revision
            || crate::sha256_json(&json!(instance.instance.settings)) != target.fingerprint
        {
            return Err(stale());
        }
        let saved = worker_store(&self.data_home)
            .write(target.workspace, |tx| {
                tx.set_worker_effort(
                    &target.key,
                    target.session,
                    target.matter.then_some((target.plan, target.generation)),
                    target.epoch,
                    req.expected_revision,
                    &req.effort,
                )
            })
            .map_err(|e| match e {
                MatterStoreError::OperationConflict => stale(),
                _ => ProjectError::code("MATTER_STORE_UNAVAILABLE"),
            })?;
        Ok(target.view(Some(saved)))
    }

    /// A fresh admission can consume an earlier choice. Resumes of an
    /// already admitted attempt use only its immutable runtime identity.
    pub(super) fn continuation_effort(&self, plan: &Value) -> Result<Option<String>, ProjectError> {
        let o = &plan["delegationOrigin"];
        if o["continueWorkerConversation"] != true
            || crate::session_projection::frozen_runtime_identity(plan).is_some()
        {
            return Ok(None);
        }
        let Some(t) = Target::from_plan(plan) else {
            return Ok(None);
        };
        let saved = t.read(self)?;
        if saved.as_ref().is_some_and(|v| v.epoch > t.epoch) {
            return Err(stale());
        }
        Ok(saved.map(|v| v.effort))
    }

    pub(super) fn continued_peer_model(
        &self,
        plan: &Value,
        model: &NativeModel,
    ) -> Result<Option<NativeModel>, ProjectError> {
        let Some(effort) = self.continuation_effort(plan)? else {
            return Ok(None);
        };
        let target = Target::from_plan(plan).ok_or_else(stale)?;
        let profile = self
            .profiles
            .read_strict(target.workspace)?
            .filter(|p| p.is_active())
            .ok_or_else(stale)?;
        let (mut binding, instance) = RuntimeInstanceStore::new(&self.data_home)
            .freeze_worker(Some(&target.specification(&effort)), None)
            .map_err(|e| ProjectError::code(e.code))?;
        if crate::sha256_json(&json!(instance.instance.settings)) != target.fingerprint {
            return Err(stale());
        }
        binding.fast_mode = Some(model.fast_mode());
        let resolved = peer_runtime::model_catalog::resolve_harness_model(
            &self.data_home,
            "session_worker",
            profile.model_policy.as_ref(),
            &binding,
        )
        .map_err(|_| unavailable())?;
        let next = model
            .with_catalog_effort(&resolved)
            .map_err(|_| unavailable())?;
        let o = &plan["delegationOrigin"];
        let selection = super::worker_selection::frozen_worker_selection(o).ok_or_else(stale)?;
        if selection["modelId"] != resolved.entry.model_id
            || selection["providerId"] != resolved.entry.provider_id
            || selection["modelProviderId"] != resolved.selection["modelProviderId"]
            || next.reasoning_effort() != Some(effort.as_str())
        {
            return Err(stale());
        }
        // Preserve the original dispatch snapshot. The native Host records
        // this turn's admitted effort in its immutable runtime identity.
        Ok(Some(next))
    }

    /// Called only when a direct successor inherits its predecessor's runtime.
    /// A different explicit runtime specification always wins.
    pub(super) fn inherited_worker_effort(
        &self,
        previous: &Value,
    ) -> Result<Option<WorkerRuntimeSpec>, ProjectError> {
        let Some(target) = Target::from_plan(previous) else {
            return Ok(None);
        };
        let Some(saved) = target.read(self)? else {
            return Ok(None);
        };
        if saved.epoch > target.epoch {
            return Err(stale());
        }
        let spec = target.specification(&saved.effort);
        let (_, instance) = RuntimeInstanceStore::new(&self.data_home)
            .freeze_worker(Some(&spec), None)
            .map_err(|e| ProjectError::code(e.code))?;
        if crate::sha256_json(&json!(instance.instance.settings)) != target.fingerprint {
            return Err(stale());
        }
        Ok(Some(spec))
    }
}
