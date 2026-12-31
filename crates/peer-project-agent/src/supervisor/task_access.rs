//! Task authority lasts for one host dispatch (ADR 187). A lease, episode,
//! generation and per-call decision are still required independently.
use super::*;
use peer_protocol::{LocalAccessLevel, TaskAccess};
use peer_runtime::conversation_host::ConversationAccess;

fn invalid() -> ProjectError {
    ProjectError::code("access_identity_invalid")
}

pub(super) fn open(
    home: &Path,
    plan: &Value,
    workspace: &str,
    session: &str,
    read_only: bool,
) -> Result<ConversationAccess, ProjectError> {
    let origin = &plan["delegationOrigin"];
    let plan_id = plan["planId"].as_str().ok_or_else(invalid)?;
    let declared = origin["readOnly"].as_bool().ok_or_else(invalid)?;
    let epoch = match origin.get("followUpEpoch") {
        None => 0,
        Some(epoch) => epoch.as_u64().ok_or_else(invalid)?,
    };
    // A pre-187 queued session has no evidence of its original ceiling.
    // Preserve the plan and its history; never backfill today's Full on restart.
    let record = origin
        .get("taskAccess")
        .ok_or_else(|| ProjectError::code("task_access_redispatch_required"))?;
    let task: TaskAccess = serde_json::from_value(record.clone()).map_err(|_| invalid())?;
    if !task.matches(workspace, plan_id, session, epoch, declared)
        || origin["sessionId"] != session
        || origin["workspaceId"] != workspace
        || (declared && !read_only)
    {
        return Err(invalid());
    }
    ConversationAccess::for_task(home, task).map_err(|error| ProjectError::code(error.0))
}

impl SessionSupervisor {
    /// Called when admitting a *new* request after completion. Queued steering
    /// and resume of the same request keep their existing task authority.
    pub(super) fn next_task_access(
        &self,
        plan: &Value,
        epoch: u64,
    ) -> Result<TaskAccess, ProjectError> {
        let o = &plan["delegationOrigin"];
        let workspace = o["workspaceId"].as_str().ok_or_else(invalid)?;
        let session = o["sessionId"].as_str().ok_or_else(invalid)?;
        let plan_id = plan["planId"].as_str().ok_or_else(invalid)?;
        let read_only = o["readOnly"].as_bool().ok_or_else(invalid)?;
        if session.is_empty()
            || plan_id.is_empty()
            || epoch <= o["followUpEpoch"].as_u64().unwrap_or_default()
        {
            return Err(invalid());
        }
        let source = crate::verifier::capture_task_policy(&self.data_home, workspace)?;
        if !read_only && source.policy.access_level == LocalAccessLevel::RestrictedLocal {
            return Err(ProjectError::code("write_not_authorized"));
        }
        Ok(TaskAccess {
            source,
            plan_id: plan_id.to_owned(),
            session_id: session.to_owned(),
            follow_up_epoch: epoch,
            read_only,
        })
    }
}
