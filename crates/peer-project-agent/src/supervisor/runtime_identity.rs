use super::{NativeModel, ProjectError, SessionSupervisor, Value, json};
use crate::BotProfile;
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};

impl SessionSupervisor {
    pub(super) async fn worker_runtime_identity(
        &self,
        plan: &Value,
        profile: Option<&BotProfile>,
        model: &NativeModel,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<RuntimeFrozenIdentity, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or(0);
        let generation = origin["executionGeneration"].as_str().unwrap_or(plan_id);
        let current = |p: &Value| p["generation"] == generation && p["epoch"] == epoch;
        let read = |entry: &Value| -> Result<RuntimeFrozenIdentity, ProjectError> {
            let frozen: RuntimeFrozenIdentity =
                serde_json::from_value(entry["identity"].clone())
                    .map_err(|_| ProjectError::code("invalid_runtime_identity"))?;
            if frozen.run_runtime_kind != RuntimeKind::Peer
                || frozen.run_id != plan_id
                || frozen.model.as_deref() != Some(model.model_id())
                || frozen.effort.as_deref() != model.reasoning_effort()
            {
                return Err(ProjectError::code("frozen_runtime_unavailable"));
            }
            Ok(frozen)
        };
        if current(&origin["runtimeAdmission"]) {
            return read(&origin["runtimeAdmission"]);
        }
        let binding = match origin.get("runtimeOverride") {
            Some(v) => Some(
                serde_json::from_value(v.clone())
                    .map_err(|_| ProjectError::code("invalid_runtime_binding"))?,
            ),
            None => profile.and_then(|p| p.runtime_binding.clone()),
        };
        if let Some(binding) = &binding {
            crate::runtime_binding::admit(binding, peer_runtime::harness::HarnessRole::Worker)
                .await?;
        }
        let mut frozen =
            crate::runtime_binding::freeze_direct(&self.data_home, profile, model, plan_id)?;
        frozen.attempt_id = uuid::Uuid::new_v4().to_string();
        frozen.turn_id = frozen.attempt_id.clone();
        let isolation = &plan["deliveryBinding"];
        if isolation["executionIsolation"] == "worktree" {
            let path = isolation["worktreePath"]
                .as_str()
                .ok_or_else(|| ProjectError::code("worktree_identity_unavailable"))?;
            let (dev, ino) = peer_store::path_dev_ino(std::path::Path::new(path))
                .map_err(|_| ProjectError::code("worktree_identity_unavailable"))?;
            frozen.worktree_id = Some(format!("{dev:x}-{ino:x}"));
        }
        let _guard = self.transition_lock()?;
        let mut latest = self.read_plan(plan_id)?;
        if !owns()
            || latest["delegationOrigin"]["executionGeneration"] != origin["executionGeneration"]
            || latest["delegationOrigin"]["followUpEpoch"] != origin["followUpEpoch"]
            || latest["deliveryBinding"] != *isolation
        {
            return Err(ProjectError::code("session_state_changed"));
        }
        if current(&latest["delegationOrigin"]["runtimeAdmission"]) {
            return read(&latest["delegationOrigin"]["runtimeAdmission"]);
        }
        latest["delegationOrigin"]["runtimeAdmission"] =
            json!({"generation":generation,"epoch":epoch,"identity":frozen});
        self.write_plan(&latest)?;
        Ok(frozen)
    }
}
